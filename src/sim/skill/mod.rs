//! Skill object model and lifecycle: creation, wiz lot, gate check, per-frame update, activation,
//! duration/cooldown and reserved random activation.
//!
//! Addressing: a detail is `(horse i, skill s, detail d)` = `race.horses[i].skill_manager.skills[s].details[d]`.
//! Collections that must run with `&mut Race` (triggers, abilities) can be taken out with `std::mem::take`,
//! updated, and put back — but then code running meanwhile sees the taken slot empty; only do it where
//! nothing else can read that slot.

pub mod ability;
pub mod modifier;
pub mod target;
pub mod trigger;
pub mod value;

use crate::data::{SkillAbilityData, SkillData};
use crate::sim::race::Race;
use crate::sim::record;
use crate::sim::skill::ability::SkillAbility;
use crate::sim::skill::trigger::{SkillTrigger, SkillTriggerCollection, TriggerSlot, Wake};
use crate::sim::skill::value::AbilityTime;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkillDetailRef {
    pub horse: usize,
    pub skill: usize,
    pub detail: usize,
}

#[derive(Clone, Debug, Default)]
pub struct SkillManager {
    /// In input order.
    pub skills: Vec<SkillBase>,
    /// Parallel to `skills` (perf: the per-frame group walk reads only these).
    pub hot: Vec<SkillHot>,
    pub used_skill_ids: Vec<i32>,
    pub prev_activated_details: Vec<SkillDetailRef>,
    pub activate_skills: Vec<SkillDetailRef>,
    pub reserved_skill_ids: Vec<i32>,
    /// Arena holding the triggers of every `SkillTriggerCollection` of this horse's details, contiguous in creation
    /// order (perf: the per-frame trigger walk reads one array per horse).
    pub triggers: Vec<SkillTrigger>,
    /// Set once construction is done. Before that `find_skill` finds nothing, so duplicate ids are not dropped
    /// while skills are added.
    pub has_skill_array: bool,
    /// Some skill has priority 1 (perf: usually none).
    pub has_first_group: bool,
    /// A random-activation modifier (ability types 36/37) was pushed to this horse; until then none is reserved.
    pub has_random_activate: bool,
    /// Per group (0 second, 1 first): the skills `update_group` visits, ascending (perf: skills that can no longer
    /// change and skills cooling down for a while are left out). Built on the first update.
    live: [Vec<u16>; 2],
    live_built: bool,
    /// Skills left out of `live` for a while, and the earliest frame and distance one of them is due.
    sleeping: Vec<Sleep>,
    next_wake: u32,
    next_wake_distance: f32,
    /// Skill update frames so far.
    frame: u32,
    /// Sleeping skills waiting for the [`trigger::epoch`] to move from `epoch`.
    epoch_sleepers: u32,
    epoch: i32,
    /// Sleeping skills waiting for the [`trigger::order_key`] to move from `order_key`.
    order_sleepers: u32,
    order_key: i32,
    /// Scratch list of `wake_sleeping` (perf: no allocation per wake).
    woken: Vec<Sleep>,
    /// Every skill is visited (reserved random activation may pick any skill).
    walk_all: bool,
}

/// A skill that certainly does nothing before frame `wake`, before the horse reaches `distance` and (if `epoch` /
/// `order`) while the owner's [`trigger::epoch`] / [`trigger::order_key`] stays: a `Rest::Cooling` one whose cooldown stays above 0 until then, its
/// stored cooldown the one after frame `since`; or a `Rest::Asleep` one (`since` = `u32::MAX`, see
/// [`Wake::asleep_until`]).
#[derive(Clone, Copy, Debug)]
struct Sleep {
    wake: u32,
    distance: f32,
    since: u32,
    skill: u16,
    epoch: bool,
    order: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SkillBase {
    pub is_activate_enable: bool,
    /// Detail 0 = the `*_1` master columns, detail 1 = `*_2`.
    pub details: [SkillDetail; 2],
    /// Skill id; the master row is [`master`].
    pub id: i32,
    pub level: i32,
}

/// The skill's era-effective master row.
pub fn master<'a>(race: &Race<'a>, s: &SkillBase) -> &'a SkillData {
    &race.data.skills[&s.id]
}

/// The per-frame state of one skill.
#[derive(Clone, Copy, Debug, Default)]
pub struct SkillHot {
    /// The master `priority`: 1 updates in the first group, 0 in the second, others never.
    pub priority: i32,
    pub cool_down_time: f32,
    rest: Rest,
}

/// What `skill_base_update` would do, from the skill's state after its last update. Holds only while the horse has
/// no reserved skills and none of the skill's details is in its previous-frame activations (the other entries only
/// matter to triggers, which wakes check live, and to additional activations, which no resting skill has).
#[derive(Clone, Copy, Debug, Default)]
enum Rest {
    #[default]
    Unknown,
    /// Idle, no cooldown, no detail cooldown: nothing, while the next trigger check of each detail is asleep (a
    /// detail that cannot activate is `Wake::NEVER`).
    Asleep([Wake; 2]),
    /// Idle, no detail cooldown, skill cooldown above 0: only the cooldown ticks, unless it runs out.
    Cooling,
    /// No detail cooldown, the active details last forever and earn no additional activations: nothing, ever.
    Inert,
    /// No detail cooldown, the active details earn no additional activations nor extra time, some are timed: only
    /// their times run down, unless one runs out.
    Running,
}

/// One condition/effect half of a skill.
#[derive(Clone, Debug, Default)]
pub struct SkillDetail {
    pub detail_index: i32,
    pub trigger: SkillTriggerCollection,
    pub pre_trigger: SkillTriggerCollection,
    pub is_need_pre_trigger_check: bool,
    pub default_cool_down_time: f32,
    pub cool_down_time: f32,
    pub is_use_skill_detail_cool_down_time: bool,
    pub is_not_activate_skill: bool,
    pub is_time_infinite: bool,
    pub left_time: f32,
    pub time: AbilityTime,
    pub skill_level: i32,
    pub is_debuff: bool,
    /// Speed 0, Heal 1, Accel 2, none -1.
    pub category: i32,
    /// `None` = an ability type without effect (6, 501..503, unknown).
    pub abilities: Vec<Option<SkillAbility>>,
    pub is_activated: bool,
}

pub fn detail<'r>(race: &'r Race, r: SkillDetailRef) -> &'r SkillDetail {
    &race.horses[r.horse].skill_manager.skills[r.skill].details[r.detail]
}

pub fn detail_mut<'r>(race: &'r mut Race, r: SkillDetailRef) -> &'r mut SkillDetail {
    &mut race.horses[r.horse].skill_manager.skills[r.skill].details[r.detail]
}

pub fn skill_id(race: &Race, r: SkillDetailRef) -> i32 {
    race.horses[r.horse].skill_manager.skills[r.skill].id
}

/// Never finds anything during construction, see `has_skill_array`.
pub fn find_skill(sm: &SkillManager, id: i32) -> Option<usize> {
    if !sm.has_skill_array {
        return None;
    }
    sm.skills.iter().position(|s| s.id == id)
}

pub fn tag_ids(m: &SkillData) -> impl Iterator<Item = i32> + '_ {
    m.tag_id.split('/').filter_map(|t| t.trim().parse().ok())
}

/// Whether an ability with this type and value is a debuff.
pub fn is_skill_demerit(ability_type: i32, v: f32) -> bool {
    match ability_type {
        1..=5 | 8 | 9 | 21 | 22 | 27 | 28 | 30..=32 => v < 0.0,
        10 => v > 1.0,
        13 | 14 => true,
        29 => !(v < 0.0),
        _ => false,
    }
}

/// Speed 0, Heal 1, Accel 2, none -1.
pub fn skill_category(ability_type: i32) -> i32 {
    match ability_type {
        7 | 9 | 13 => 1,
        21 | 22 | 27 => 0,
        31 => 2,
        _ => -1,
    }
}

/// Trigger construction may draw RNG, in order: detail 1 pre, cond, abilities 1..3, then detail 2.
pub fn create_skill(race: &mut Race, i: usize) {
    let data = race.data;
    let n = race.horses[i].horse_data.skills.len();
    race.horses[i].skill_manager = SkillManager {
        skills: Vec::with_capacity(n),
        hot: Vec::with_capacity(n),
        ..Default::default()
    };
    for k in 0..n {
        let s = race.horses[i].horse_data.skills[k];
        // An unknown id is skipped.
        let Some(m) = data.skills.get(&s.skill_id) else {
            continue;
        };
        // Duplicate check (never true here, see `has_skill_array`).
        if find_skill(&race.horses[i].skill_manager, m.id).is_some() {
            continue;
        }
        let sm = &mut race.horses[i].skill_manager;
        sm.hot.push(SkillHot {
            priority: m.priority,
            ..Default::default()
        });
        sm.has_first_group |= m.priority == 1;
        sm.skills.push(SkillBase {
            id: m.id,
            level: s.level,
            ..Default::default()
        });
        let si = sm.skills.len() - 1;
        setup_detail(race, i, si, m);
    }
    race.horses[i].skill_manager.has_skill_array = true;
    race.horses[i].is_skill_initialized = true;
}

/// Whether skill `id` can never activate for horse `owner` in this race: every detail with conditions has a
/// precondition or condition that is [`trigger::never_true`]. Unknown skills and ones without conditions count as
/// possible. May draw RNG (see there).
pub fn never_activates(race: &mut Race, owner: usize, id: i32) -> bool {
    let data = race.data;
    let Some(s) = data.skills.get(&id) else {
        return false;
    };
    let mut used = s
        .details
        .iter()
        .filter(|d| !d.precondition.is_empty() || !d.condition.is_empty())
        .peekable();
    used.peek().is_some()
        && used.all(|d| {
            trigger::never_true(race, owner, &d.precondition)
                || trigger::never_true(race, owner, &d.condition)
        })
}

fn setup_detail(race: &mut Race, i: usize, si: usize, m: &SkillData) {
    let course_distance = race.info.race_course_set.distance;
    let (div_time, div_cd) = (
        race.data.param.Skill.AbilityTimeDivideDistance,
        race.data.param.Skill.CoolDownTimeDivideDistance,
    );
    let level = race.horses[i].skill_manager.skills[si].level;
    for d in 0..2 {
        let dd = &m.details[d];
        let r = SkillDetailRef {
            horse: i,
            skill: si,
            detail: d,
        };
        let ability_time = dd.float_ability_time as f32 * 0.0001;
        let cool_down = dd.float_cooldown_time as f32 * 0.0001;
        let dist_rate_time = value::calc_ability_time_by_distance_rate(course_distance, div_time);
        let ability_time = dist_rate_time * ability_time;
        let tc = value::AbilityTime::new(dd.ability_time_usage, ability_time, dist_rate_time);
        race.horses[i].skill_manager.skills[si].details[d] = SkillDetail {
            detail_index: d as i32,
            time: tc,
            cool_down_time: 0.0,
            is_time_infinite: ability_time < 0.0,
            default_cool_down_time: value::calc_cool_down_time_by_distance(
                cool_down,
                course_distance,
                div_cd,
            ),
            skill_level: level,
            abilities: Vec::with_capacity(
                dd.abilities
                    .iter()
                    .filter(|ab| ab.ability_type != 0)
                    .count(),
            ),
            ..Default::default()
        };
        // Trigger construction may draw RNG.
        let pre = trigger::create_trigger_collection(race, r, &dd.precondition);
        let cond = trigger::create_trigger_collection(race, r, &dd.condition);
        let arena = &race.horses[i].skill_manager.triggers;
        let other_detail = trigger::collection_has_activate_other_skill_detail(arena, &pre)
            || trigger::collection_has_activate_other_skill_detail(arena, &cond);
        let det = detail_mut(race, r);
        det.is_need_pre_trigger_check = !matches!(pre, SkillTriggerCollection::Null);
        det.is_use_skill_detail_cool_down_time = other_detail;
        det.is_not_activate_skill = other_detail;
        det.pre_trigger = pre;
        det.trigger = cond;
        let a1 = &dd.abilities[0];
        det.is_debuff = a1.ability_type != 0
            && is_skill_demerit(a1.ability_type, a1.float_ability_value as f32 * 0.0001);
        det.category = skill_category(a1.ability_type);
        for ab in &dd.abilities {
            if ab.ability_type != 0 {
                if let Some(a) = create_ability(race, r, level, ab) {
                    detail_mut(race, r).abilities.push(a);
                }
            }
        }
    }
}

/// `None` = not added; `Some(None)` = an ability without effect. The target is always created.
fn create_ability(
    race: &mut Race,
    r: SkillDetailRef,
    level: i32,
    ab: &SkillAbilityData,
) -> Option<Option<SkillAbility>> {
    let t = ab.ability_type;
    let value = ab.float_ability_value as f32 * 0.0001;
    let is_demerit = t != 0 && is_skill_demerit(t, value);
    let target = target::SkillTarget::new(r.horse, ab.target_type, ab.target_value, is_demerit);
    if t < 1 {
        return None;
    }
    match t {
        1..=5 | 7..=14 | 21 | 22 | 27..=32 | 35..=38 => {
            Some(Some(ability::SkillAbility::new(race, r, level, ab, target)))
        }
        _ => Some(None),
    }
}

/// Pre-race wiz lot: decides which `activate_lot` skills may activate this race. `base_wiz` is the halved wiz.
pub fn lot_activate_skill(race: &mut Race, i: usize) {
    let p = &race.data.param.Skill;
    let (v1, v2, min) = (
        p.LotActivatePerVal1,
        p.LotActivatePerVal2,
        p.ActivatePerMin as f32,
    );
    for s in 0..race.horses[i].skill_manager.skills.len() {
        let enable = if master(race, &race.horses[i].skill_manager.skills[s]).activate_lot == 1 {
            let wiz = crate::sim::physics::stats::base_wiz_for(
                &race.horses[i],
                crate::api::wiz_mechanic::SKILLS,
            );
            // One f64 expression, rounded at the store.
            let thr = (v1 as f64 - v2 as f64 / wiz as f64) as f32;
            let thr = if min > thr { min } else { thr };
            let r = race.rng.random_float(100.0);
            r < thr
        } else {
            true
        };
        race.horses[i].skill_manager.skills[s].is_activate_enable = enable;
    }
}

pub fn check_skill_trigger_and_activate_first_group(race: &mut Race, i: usize) {
    for s in 0..race.horses[i].skill_manager.skills.len() {
        if race.horses[i].skill_manager.hot[s].priority == 1 {
            skill_base_check_trigger_and_activate(race, i, s);
        }
    }
}

pub fn check_skill_trigger_and_activate_second_group(race: &mut Race, i: usize) {
    for s in 0..race.horses[i].skill_manager.skills.len() {
        if race.horses[i].skill_manager.hot[s].priority == 0 {
            skill_base_check_trigger_and_activate(race, i, s);
        }
    }
}

/// Gate check of one skill (dt = 0): no cooldown, no break, already-activated details are re-checked.
pub fn skill_base_check_trigger_and_activate(race: &mut Race, i: usize, s: usize) {
    let enable = race.horses[i].skill_manager.skills[s].is_activate_enable;
    for d in 0..race.horses[i].skill_manager.skills[s].details.len() {
        let r = SkillDetailRef {
            horse: i,
            skill: s,
            detail: d,
        };
        if (enable || detail_is_reserved_random_activate(race, r))
            && detail_update_trigger_and_activate(race, r, 0.0)
        {
            add_prev_activate_skill_detail(race, r);
        }
    }
}

pub fn update_first_group(race: &mut Race, i: usize, dt: f32) {
    race.horses[i].skill_manager.frame += 1;
    if race.horses[i].skill_manager.has_first_group {
        update_group(race, i, 1, dt);
    }
}

pub fn update_second_group(race: &mut Race, i: usize, dt: f32) {
    update_group(race, i, 0, dt);
    let sm = &mut race.horses[i].skill_manager;
    if sm.has_random_activate && !sm.walk_all {
        let frame = sm.frame;
        for z in std::mem::take(&mut sm.sleeping) {
            if z.since != u32::MAX {
                let hot = &mut sm.hot[z.skill as usize];
                hot.cool_down_time = cool_down_after(hot.cool_down_time, frame - z.since);
            }
        }
        sm.epoch_sleepers = 0;
        sm.order_sleepers = 0;
        sm.walk_all = true;
    }
    update_random_activate_skill_id_list(race, i);
}

/// The cooldown after `frames` more frames of `Rest::Cooling` ticks that all stay above 0.
fn cool_down_after(mut cd: f32, frames: u32) -> f32 {
    for _ in 0..frames {
        cd = cd - crate::sim::race::DT;
        debug_assert!(0.0 < cd);
    }
    cd
}

/// Frames a `Rest::Cooling` cooldown of `cd` certainly stays above 0: each f32 tick takes at most DT + ulp(cd) / 2.
fn cooling_frames(cd: f32) -> u32 {
    let step = crate::sim::race::DT as f64 + (f32::from_bits(cd.to_bits() + 1) - cd) as f64;
    ((cd as f64 / step).floor() - 1.0).clamp(0.0, 1e6) as u32
}

/// For a skill with no previous-frame activation of its own: `Some(None)` if it can leave `live` for good,
/// `Some(Some(_))` if it certainly does nothing for a while (from now on).
fn retires(race: &Race, i: usize, s: usize) -> Option<Option<Sleep>> {
    let sm = &race.horses[i].skill_manager;
    let hot = &sm.hot[s];
    let (frame, skill) = (sm.frame, s as u16);
    match hot.rest {
        Rest::Inert => Some(None),
        Rest::Asleep([w0, w1]) => {
            let u = w0.asleep_until(race, i)?.and(w1.asleep_until(race, i)?);
            if u.frames == 0 {
                None
            } else if u.frames == u32::MAX && u.distance == f32::INFINITY && !u.epoch && !u.order {
                Some(None)
            } else {
                let wake = frame.saturating_add(u.frames).saturating_add(1);
                Some(Some(Sleep {
                    wake,
                    distance: u.distance,
                    since: u32::MAX,
                    skill,
                    epoch: u.epoch,
                    order: u.order,
                }))
            }
        }
        Rest::Cooling => match cooling_frames(hot.cool_down_time) {
            0 => None,
            n => Some(Some(Sleep {
                wake: frame + n + 1,
                distance: f32::INFINITY,
                since: frame,
                skill,
                epoch: false,
                order: false,
            })),
        },
        _ => None,
    }
}

fn push_sleep(race: &mut Race, i: usize, z: Sleep) {
    let epoch = trigger::epoch(race, i);
    let order_key = trigger::order_key(race, i);
    let sm = &mut race.horses[i].skill_manager;
    if z.epoch {
        debug_assert!(sm.epoch_sleepers == 0 || sm.epoch == epoch);
        sm.epoch = epoch;
        sm.epoch_sleepers += 1;
    }
    if z.order {
        debug_assert!(sm.order_sleepers == 0 || sm.order_key == order_key);
        sm.order_key = order_key;
        sm.order_sleepers += 1;
    }
    sm.sleeping.push(z);
    sm.next_wake = sm.next_wake.min(z.wake);
    sm.next_wake_distance = sm.next_wake_distance.min(z.distance);
}

/// `skill_base_update` of every skill of the group, skipping the ones whose [`Rest`] says nothing would happen.
/// Without reserved skills only the `live` ones are visited: the others would do nothing (sleeping cooldowns tick in
/// [`cool_down_after`]).
fn update_group(race: &mut Race, i: usize, priority: usize, dt: f32) {
    let sm = &mut race.horses[i].skill_manager;
    if sm.walk_all {
        return update_group_all(race, i, priority as i32, dt);
    }
    if !sm.live_built {
        for (s, hot) in sm.hot.iter().enumerate() {
            if let p @ (0 | 1) = hot.priority {
                sm.live[p as usize].push(s as u16);
            }
        }
        sm.live_built = true;
        sm.next_wake = u32::MAX;
        sm.next_wake_distance = f32::INFINITY;
    }
    if wake_due(race, i) {
        wake_sleeping(race, i);
    }
    let mut k = 0;
    while k < race.horses[i].skill_manager.live[priority].len() {
        let sm = &race.horses[i].skill_manager;
        let s = sm.live[priority][k] as usize;
        let own_prev = !sm.prev_activated_details.is_empty()
            && sm.prev_activated_details.iter().any(|r| r.skill == s);
        if !own_prev {
            match &sm.hot[s].rest {
                Rest::Asleep([w0, w1]) => {
                    if w0.is_asleep(race, i) && w1.is_asleep(race, i) {
                        k += 1;
                        continue;
                    }
                }
                Rest::Inert => {
                    k += 1;
                    continue;
                }
                Rest::Running => {
                    if run_down(race, i, s, dt) {
                        k += 1;
                        continue;
                    }
                }
                Rest::Cooling => {
                    let hot = &mut race.horses[i].skill_manager.hot[s];
                    let cd = hot.cool_down_time - dt;
                    if 0.0 < cd {
                        hot.cool_down_time = cd;
                        k += 1;
                        continue;
                    }
                }
                Rest::Unknown => {}
            }
        }
        skill_base_update(race, i, s, dt);
        refresh_rest(race, i, s);
        // An activation wakes the skills sleeping on the activation count (the earlier ones wait for the next frame).
        if wake_due(race, i) {
            wake_sleeping(race, i);
            k = race.horses[i].skill_manager.live[priority].partition_point(|&x| (x as usize) < s);
        }
        let own_prev = race.horses[i]
            .skill_manager
            .prev_activated_details
            .iter()
            .any(|r| r.skill == s);
        match retires(race, i, s) {
            Some(sleep) if !own_prev => {
                race.horses[i].skill_manager.live[priority].remove(k);
                if let Some(z) = sleep {
                    push_sleep(race, i, z);
                }
            }
            _ => k += 1,
        }
    }
}

/// Whether a sleeping skill is due: its frame, its distance, or a new [`trigger::epoch`].
fn wake_due(race: &Race, i: usize) -> bool {
    let sm = &race.horses[i].skill_manager;
    sm.next_wake <= sm.frame
        || sm.next_wake_distance <= race.horses[i].distance
        || (sm.epoch_sleepers > 0 && sm.epoch != trigger::epoch(race, i))
        || (sm.order_sleepers > 0 && sm.order_key != trigger::order_key(race, i))
}

/// Puts the due sleeping skills back into `live` (cooldowns caught up to the end of the previous frame), unless
/// an asleep one certainly stays asleep for a while again.
fn wake_sleeping(race: &mut Race, i: usize) {
    let distance = race.horses[i].distance;
    let epoch = trigger::epoch(race, i);
    let order_key = trigger::order_key(race, i);
    let sm = &mut race.horses[i].skill_manager;
    let frame = sm.frame;
    let epoch_moved = sm.epoch != epoch;
    let order_moved = sm.order_key != order_key;
    let mut due = std::mem::take(&mut sm.woken);
    sm.sleeping.retain(|z| {
        let is_due = z.wake <= frame
            || z.distance <= distance
            || (z.epoch && epoch_moved)
            || (z.order && order_moved);
        if is_due {
            due.push(*z);
        }
        !is_due
    });
    sm.epoch_sleepers = sm.sleeping.iter().filter(|z| z.epoch).count() as u32;
    sm.order_sleepers = sm.sleeping.iter().filter(|z| z.order).count() as u32;
    sm.next_wake = sm.sleeping.iter().map(|z| z.wake).min().unwrap_or(u32::MAX);
    sm.next_wake_distance = sm
        .sleeping
        .iter()
        .map(|z| z.distance)
        .fold(f32::INFINITY, f32::min);
    for &z in &due {
        let s = z.skill as usize;
        if z.since != u32::MAX {
            let hot = &mut race.horses[i].skill_manager.hot[s];
            hot.cool_down_time = cool_down_after(hot.cool_down_time, frame - 1 - z.since);
        } else {
            match retires(race, i, s) {
                Some(Some(again)) => {
                    push_sleep(race, i, again);
                    continue;
                }
                Some(None) => continue,
                None => {}
            }
        }
        let sm = &mut race.horses[i].skill_manager;
        let live = &mut sm.live[sm.hot[s].priority as usize];
        let at = live.partition_point(|&x| x < z.skill);
        live.insert(at, z.skill);
    }
    due.clear();
    race.horses[i].skill_manager.woken = due;
}

/// [`update_group`] over every skill.
fn update_group_all(race: &mut Race, i: usize, priority: i32, dt: f32) {
    for s in 0..race.horses[i].skill_manager.hot.len() {
        let sm = &race.horses[i].skill_manager;
        let hot = sm.hot[s];
        if hot.priority != priority {
            continue;
        }
        if sm.reserved_skill_ids.is_empty()
            && !sm.prev_activated_details.iter().any(|r| r.skill == s)
        {
            match hot.rest {
                Rest::Asleep([w0, w1]) if w0.is_asleep(race, i) && w1.is_asleep(race, i) => {
                    continue;
                }
                Rest::Inert => continue,
                Rest::Running if run_down(race, i, s, dt) => continue,
                Rest::Cooling => {
                    // The tick of `skill_base_update` when the cooldown stays above 0.
                    let cd = hot.cool_down_time - dt;
                    if 0.0 < cd {
                        race.horses[i].skill_manager.hot[s].cool_down_time = cd;
                        continue;
                    }
                }
                _ => {}
            }
        }
        skill_base_update(race, i, s, dt);
        refresh_rest(race, i, s);
    }
}

/// The frame of a `Running` skill: false (and nothing changed) if a timed active detail runs out.
fn run_down(race: &mut Race, i: usize, s: usize, dt: f32) -> bool {
    let details = &mut race.horses[i].skill_manager.skills[s].details;
    let timed = |d: &SkillDetail| d.is_activated && !d.is_time_infinite;
    let left = details.each_ref().map(|d| d.left_time - dt);
    if details
        .iter()
        .zip(left)
        .any(|(d, t)| timed(d) && !(0.0 < t))
    {
        return false;
    }
    for (d, t) in details.iter_mut().zip(left) {
        if timed(d) {
            d.left_time = t;
        }
    }
    true
}

fn refresh_rest(race: &mut Race, i: usize, s: usize) {
    let sm = &mut race.horses[i].skill_manager;
    let b = &sm.skills[s];
    let hot = &mut sm.hot[s];
    hot.rest = if b
        .details
        .iter()
        .any(|d| d.is_use_skill_detail_cool_down_time)
    {
        Rest::Unknown
    } else if b.details.iter().any(|d| d.is_activated) {
        let plain = |d: &SkillDetail| {
            (d.is_time_infinite || d.time.usage != 4)
                && d.abilities.iter().flatten().all(|a| {
                    matches!(
                        a.ability_additional_activate,
                        ability::SkillAbilityAdditionalActivate::Null
                    )
                })
        };
        let active = || b.details.iter().filter(|d| d.is_activated);
        if !active().all(plain) {
            Rest::Unknown
        } else if active().all(|d| d.is_time_infinite) {
            Rest::Inert
        } else {
            Rest::Running
        }
    } else if hot.cool_down_time <= 0.0 {
        Rest::Asleep(b.details.each_ref().map(|d| {
            let next = if d.is_need_pre_trigger_check {
                &d.pre_trigger
            } else {
                &d.trigger
            };
            match next {
                SkillTriggerCollection::Collection { wake, .. } if b.is_activate_enable => *wake,
                _ => Wake::NEVER,
            }
        }))
    } else if 0.0 < hot.cool_down_time {
        Rest::Cooling
    } else {
        Rest::Unknown
    };
}

/// The skill list itself is kept; finished horses no longer update skills.
pub fn clear_skills(race: &mut Race, i: usize) {
    for s in 0..race.horses[i].skill_manager.skills.len() {
        for d in 0..race.horses[i].skill_manager.skills[s].details.len() {
            detail_stop(
                race,
                SkillDetailRef {
                    horse: i,
                    skill: s,
                    detail: d,
                },
            );
        }
    }
    for h in &mut race.horses[i].skill_manager.hot {
        h.rest = Rest::Unknown;
    }
}

fn add_prev_activate_skill_detail(race: &mut Race, r: SkillDetailRef) {
    let l = &mut race.horses[r.horse].skill_manager.prev_activated_details;
    if !l.contains(&r) {
        l.push(r);
    }
}

/// Per-frame update of one skill: active details run; otherwise the skill cooldown ticks and the first detail whose
/// trigger fires activates. Details with their own cooldown are handled separately at the end.
pub fn skill_base_update(race: &mut Race, i: usize, s: usize, dt: f32) {
    let nd = race.horses[i].skill_manager.skills[s].details.len();
    let rf = |d: usize| SkillDetailRef {
        horse: i,
        skill: s,
        detail: d,
    };
    if race.horses[i].is_complete_first_update
        && !race.horses[i]
            .skill_manager
            .prev_activated_details
            .is_empty()
    {
        for d in 0..nd {
            let l = &mut race.horses[i].skill_manager.prev_activated_details;
            if let Some(k) = l.iter().position(|x| *x == rf(d)) {
                l.remove(k);
            }
        }
    }
    let any_normal_active = (0..nd).any(|d| {
        let det = detail(race, rf(d));
        !det.is_use_skill_detail_cool_down_time && det.is_activated
    });
    if any_normal_active {
        for d in 0..nd {
            let det = detail(race, rf(d));
            if det.is_activated
                && !det.is_use_skill_detail_cool_down_time
                && detail_update_skill(race, rf(d), dt)
            {
                let cd = detail(race, rf(d)).default_cool_down_time;
                race.horses[i].skill_manager.hot[s].cool_down_time = cd;
            }
        }
    } else {
        let sm = &mut race.horses[i].skill_manager;
        let enable = sm.skills[s].is_activate_enable;
        let base = &mut sm.hot[s];
        if 0.0 < base.cool_down_time {
            base.cool_down_time -= dt;
            if base.cool_down_time < 0.0 {
                base.cool_down_time = 0.0;
            }
        }
        if base.cool_down_time <= 0.0 {
            for d in 0..nd {
                if !(enable || detail_is_reserved_random_activate(race, rf(d))) {
                    continue;
                }
                let det = detail(race, rf(d));
                if !det.is_activated
                    && !det.is_use_skill_detail_cool_down_time
                    && detail_update_trigger_and_activate(race, rf(d), dt)
                {
                    add_prev_activate_skill_detail(race, rf(d));
                    break;
                }
            }
        }
    }
    for d in 0..nd {
        let det = detail(race, rf(d));
        if !det.is_use_skill_detail_cool_down_time {
            continue;
        }
        if !det.is_activated {
            if detail_check_cool_down(race, rf(d), dt)
                && detail_update_trigger_and_activate(race, rf(d), dt)
                && !detail(race, rf(d)).is_not_activate_skill
            {
                add_prev_activate_skill_detail(race, rf(d));
            }
        } else {
            detail_update_skill(race, rf(d), dt);
        }
    }
}

/// Ticks the detail's own cooldown; true once it is over.
fn detail_check_cool_down(race: &mut Race, r: SkillDetailRef, dt: f32) -> bool {
    let det = detail_mut(race, r);
    if 0.0 < det.cool_down_time {
        det.cool_down_time -= dt;
        if det.cool_down_time < 0.0 {
            det.cool_down_time = 0.0;
        }
    }
    det.cool_down_time <= 0.0
}

/// Checks the triggers and activates the detail. The precondition latches: once met it is not checked again.
pub fn detail_update_trigger_and_activate(race: &mut Race, r: SkillDetailRef, dt: f32) -> bool {
    let reserved = detail_is_reserved_random_activate(race, r);
    let det = detail(race, r);
    let check_pre = !reserved && det.is_need_pre_trigger_check;
    // Nothing to update (a detail without conditions, e.g. an unused second detail).
    if !check_pre && matches!(det.trigger, SkillTriggerCollection::Null) {
        return false;
    }
    if check_pre {
        if !trigger::collection_update(race, r, TriggerSlot::Pre, dt, reserved) {
            return false;
        }
        detail_mut(race, r).is_need_pre_trigger_check = false;
    }
    if !trigger::collection_update(race, r, TriggerSlot::Main, dt, reserved) {
        return false;
    }
    detail_activate(race, r);
    true
}

/// Bit per target horse index of the first ability (none for an ability without effect).
fn calc_target_flags(race: &Race, r: SkillDetailRef) -> i32 {
    let Some(Some(ab)) = detail(race, r).abilities.first() else {
        return 0;
    };
    ab.target.targets.iter().fold(0u32, |f, &h| {
        f | 1u32 << (race.horses[h].horse_data.horse_index & 31)
    }) as i32
}

pub fn detail_activate(race: &mut Race, r: SkillDetailRef) {
    detail_mut(race, r).is_activated = true;
    let t = value::ability_time(race, r);
    detail_mut(race, r).left_time = t;
    for k in 0..detail(race, r).abilities.len() {
        if detail(race, r).abilities[k].is_some() {
            ability::activate(race, r, k, false);
        }
    }
    record_skill_event(race, r);
    let det = detail(race, r);
    if det.is_not_activate_skill {
        return;
    }
    let i = r.horse;
    let m = master(race, &race.horses[i].skill_manager.skills[r.skill]);
    let id = m.id;
    let is_heal = det
        .abilities
        .iter()
        .flatten()
        .any(|ab| ab.ability_type == 9 && ab.ability_value_on_activate > 0.0);
    let course_distance = race.info.race_course_set.distance;
    let tag_group = &race.data.param.Skill.AbilityValueUsageTagGroup1Array;
    let specific = !tag_group.is_empty() && tag_ids(m).any(|t| tag_group.contains(&t));
    let h = &mut race.horses[i];
    if !h.skill_manager.activate_skills.contains(&r) {
        h.skill_manager.activate_skills.push(r);
    }
    if !h.skill_manager.used_skill_ids.contains(&id) {
        h.skill_manager.used_skill_ids.push(id);
    }
    // Counted only for Start..LastSpurt.
    let phase = h.phase as usize;
    if phase < h.activate_skill_count_by_phase.len() {
        h.activate_skill_count_by_phase[phase] += 1;
    }
    let second_half = course_distance as f32 * 0.5 <= h.distance;
    h.activate_skill_count_by_distance[second_half as usize] += 1;
    if is_heal {
        h.activate_heal_skill_count += 1;
    }
    if specific {
        h.activate_specific_tag_group_skill_count += 1;
    }
    let infinite = detail(race, r).is_time_infinite;
    record::open_skill_span(race, r, id, infinite);
}

/// At the gate (time <= 0) the target flags are 0 and the continue time is -1.
fn record_skill_event(race: &mut Race, r: SkillDetailRef) {
    let time = race.accumulate_time_since_start;
    let det = detail(race, r);
    let (flags, continue_time) = if 0.0 < time {
        // The continue time is computed in f64.
        (
            calc_target_flags(race, r),
            crate::sim::util::f64_to_i32(det.left_time as f64 * 10000.0),
        )
    } else {
        (0, -1)
    };
    let (detail_index, activate_type) = (det.detail_index, det.is_not_activate_skill as i32);
    let id = skill_id(race, r);
    let horse_index = race.horses[r.horse].horse_data.horse_index as usize;
    record::add_skill_event(
        race,
        horse_index,
        id,
        detail_index,
        flags,
        time,
        continue_time,
        activate_type,
    );
}

/// Returns true when the detail ended this frame.
pub fn detail_update_skill(race: &mut Race, r: SkillDetailRef, dt: f32) -> bool {
    if detail(race, r).is_activated {
        for k in 0..detail(race, r).abilities.len() {
            if detail(race, r).abilities[k].is_none() {
                continue;
            }
            let n = ability::calc_additional_activate_count(race, r, k);
            for _ in 0..n {
                ability::activate(race, r, k, true);
            }
        }
        if !detail(race, r).is_time_infinite {
            value::update_ability_time(race, r);
            let add = value::additional_ability_time(race, r);
            if 0.0 < add {
                let det = detail_mut(race, r);
                det.left_time = add + det.left_time;
                for k in 0..detail(race, r).abilities.len() {
                    if detail(race, r).abilities[k].is_some() {
                        ability::add_ability_time(race, r, k, add);
                    }
                }
            }
        }
    }
    let det = detail_mut(race, r);
    if det.is_time_infinite {
        return false;
    }
    det.left_time -= dt;
    if 0.0 < det.left_time {
        return false;
    }
    detail_stop(race, r);
    true
}

pub fn detail_stop(race: &mut Race, r: SkillDetailRef) {
    if !detail(race, r).is_activated {
        return;
    }
    record::close_skill_span(race, r);
    detail_mut(race, r).is_activated = false;
    for k in 0..detail(race, r).abilities.len() {
        if detail(race, r).abilities[k].is_some() {
            ability::stop(race, r, k);
        }
    }
    value::time_calculator_init(race, r);
    let l = &mut race.horses[r.horse].skill_manager.activate_skills;
    if let Some(k) = l.iter().position(|x| *x == r) {
        l.remove(k);
    }
    let det = detail_mut(race, r);
    det.cool_down_time = det.default_cool_down_time;
}

/// Whether this is detail 0 of a skill reserved for random activation.
pub fn detail_is_reserved_random_activate(race: &Race, r: SkillDetailRef) -> bool {
    r.detail == 0
        && race.horses[r.horse]
            .skill_manager
            .reserved_skill_ids
            .contains(&skill_id(race, r))
}

/// Re-draws the skills reserved for random activation (ability types 36/37, unused in current data): per modifier,
/// up to n eligible skills drawn from the race RNG.
pub fn update_random_activate_skill_id_list(race: &mut Race, i: usize) {
    use crate::sim::defs::SkillModifierParam as P;
    if !race.horses[i].skill_manager.has_random_activate {
        return;
    }
    race.horses[i].skill_manager.reserved_skill_ids.clear();
    for (param, rarities) in [
        (P::ActivateRandomRareSkill, &[2, 6][..]),
        (P::ActivateRandomNormalAndRareSkill, &[1, 2, 6][..]),
    ] {
        let n = crate::sim::util::f32_to_i32(
            race.horses[i]
                .skill_modifier_receiver
                .apply_modifier(param, 0.0),
        );
        if n <= 0 {
            continue;
        }
        let sm = &race.horses[i].skill_manager;
        let mut cand: Vec<i32> = sm
            .skills
            .iter()
            .zip(&sm.hot)
            .filter(|(s, hot)| {
                let m = master(race, s);
                rarities.contains(&m.rarity)
                    && m.details[0].float_ability_time != -1
                    && hot.cool_down_time <= 0.0
                    && m.is_general_skill == 1
                    && sm
                        .activate_skills
                        .iter()
                        .all(|d| race.horses[d.horse].skill_manager.skills[d.skill].id != m.id)
                    && !sm.reserved_skill_ids.contains(&m.id)
            })
            .map(|(s, _)| s.id)
            .collect();
        for _ in 0..n.min(cand.len() as i32) {
            let k = race.rng.random_int_range(0, cand.len() as i32) as usize;
            race.horses[i]
                .skill_manager
                .reserved_skill_ids
                .push(cand.remove(k));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn cooling_frames_stay_above_zero() {
        for cd in [
            0.01f32, 0.0666, 0.07, 0.2, 0.2664, 1.0, 3.3, 29.9, 100.0, 500.0, 1234.567, 3000.0,
        ] {
            let n = super::cooling_frames(cd);
            let mut x = cd;
            for _ in 0..n {
                x = x - crate::sim::race::DT;
                assert!(0.0 < x, "cd {cd}: {n} frames");
            }
        }
    }
}
