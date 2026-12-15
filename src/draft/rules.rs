//! Uma Drafter 5v5 match rules: podium points, first to the target, at most `max_races` races.

use serde::{Deserialize, Serialize};

/// Team A or team B.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Team {
    A,
    B,
}

impl Team {
    pub fn index(self) -> usize {
        match self {
            Team::A => 0,
            Team::B => 1,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Team::A => "A",
            Team::B => "B",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Rules {
    /// Points for 1st, 2nd, 3rd, ... (finishers past the list score 0).
    pub points: Vec<i32>,
    /// A team that reaches this many points wins the match.
    pub target: i32,
    /// Races in a match at most.
    pub max_races: usize,
    /// Runners per team (both teams run in every race).
    pub team_size: usize,
}

impl Default for Rules {
    /// Season 3 Uma Drafter 5v5: 4/2/1, first to 25, up to 7 races, 5 per team.
    fn default() -> Rules {
        Rules {
            points: vec![4, 2, 1],
            target: 25,
            max_races: 7,
            team_size: 5,
        }
    }
}

impl Rules {
    pub fn validate(&self) -> Result<(), String> {
        if self.team_size == 0 || self.team_size * 2 > 32 {
            return Err(format!("team_size {} out of range 1..=16", self.team_size));
        }
        if self.points.iter().any(|&p| p < 0) {
            return Err("points must be >= 0".into());
        }
        if self.max_races == 0 || self.target <= 0 {
            return Err("max_races and target must be > 0".into());
        }
        Ok(())
    }

    /// Points for a 1-based finishing place.
    pub fn points_for_place(&self, place: i32) -> i32 {
        usize::try_from(place - 1)
            .ok()
            .and_then(|i| self.points.get(i))
            .copied()
            .unwrap_or(0)
    }

    /// Team points of one race. `places[k]` is runner k's 1-based place, `teams[k]` its team.
    pub fn race_points(&self, places: &[i32], teams: &[Team]) -> [i32; 2] {
        let mut pts = [0; 2];
        for (&p, &t) in places.iter().zip(teams) {
            pts[t.index()] += self.points_for_place(p);
        }
        pts
    }
}

/// How a match ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchOutcome {
    pub races_played: usize,
    pub points: [i32; 2],
    /// None = draw (only possible under rules where neither team must reach the target).
    pub winner: Option<Team>,
    /// Whether the winner reached the target (false = decided on points after `max_races`).
    pub reached_target: bool,
}

/// Plays races in order until a team reaches the target or `max_races` are run. `next_race(k)` runs race k (0-based)
/// and returns its team points; it is not called for races after the match is decided.
pub fn play_match(rules: &Rules, mut next_race: impl FnMut(usize) -> [i32; 2]) -> MatchOutcome {
    let mut pts = [0; 2];
    for k in 0..rules.max_races {
        let r = next_race(k);
        pts[0] += r[0];
        pts[1] += r[1];
        let (a, b) = (pts[0] >= rules.target, pts[1] >= rules.target);
        if a || b {
            let winner = if a && b {
                leader(pts)
            } else if a {
                Some(Team::A)
            } else {
                Some(Team::B)
            };
            return MatchOutcome {
                races_played: k + 1,
                points: pts,
                winner,
                reached_target: true,
            };
        }
    }
    MatchOutcome {
        races_played: rules.max_races,
        points: pts,
        winner: leader(pts),
        reached_target: false,
    }
}

fn leader(p: [i32; 2]) -> Option<Team> {
    match p[0].cmp(&p[1]) {
        std::cmp::Ordering::Greater => Some(Team::A),
        std::cmp::Ordering::Less => Some(Team::B),
        std::cmp::Ordering::Equal => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rules_are_the_season_3_format() {
        let r = Rules::default();
        assert_eq!(r.points, vec![4, 2, 1]);
        assert_eq!((r.target, r.max_races, r.team_size), (25, 7, 5));
        assert_eq!(r.points_for_place(1), 4);
        assert_eq!(r.points_for_place(3), 1);
        assert_eq!(r.points_for_place(4), 0);
        assert_eq!(r.points_for_place(0), 0);
    }

    #[test]
    fn race_points_sum_to_seven() {
        let r = Rules::default();
        let teams = [
            Team::A,
            Team::A,
            Team::A,
            Team::A,
            Team::A,
            Team::B,
            Team::B,
            Team::B,
            Team::B,
            Team::B,
        ];
        // A takes 1st and 3rd, B 2nd.
        let places = [1, 3, 4, 5, 6, 2, 7, 8, 9, 10];
        assert_eq!(r.race_points(&places, &teams), [5, 2]);
        // Sweep.
        let places = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        assert_eq!(r.race_points(&places, &teams), [7, 0]);
    }

    #[test]
    fn sweep_ends_after_four_races() {
        let o = play_match(&Rules::default(), |_| [7, 0]);
        assert_eq!(
            o,
            MatchOutcome {
                races_played: 4,
                points: [28, 0],
                winner: Some(Team::A),
                reached_target: true
            }
        );
    }

    #[test]
    fn match_stops_calling_races_once_decided() {
        let mut called = 0;
        let o = play_match(&Rules::default(), |_| {
            called += 1;
            [0, 7]
        });
        assert_eq!(called, 4);
        assert_eq!(o.winner, Some(Team::B));
    }

    #[test]
    fn seven_points_per_race_always_produce_a_winner_by_race_seven() {
        // Every split of 7 points, every sequence of 7 races: a team always reaches 25 (49 points, 24+24 < 49), and
        // never both in the same race.
        let splits = [
            [7, 0],
            [6, 1],
            [5, 2],
            [4, 3],
            [3, 4],
            [2, 5],
            [1, 6],
            [0, 7],
        ];
        // 8^7 = 2M sequences: sample them with a fixed LCG instead.
        let mut s: u64 = 12345;
        for _ in 0..200_000 {
            let o = play_match(&Rules::default(), |_| {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                splits[(s >> 33) as usize % 8]
            });
            assert!(o.reached_target);
            assert!(o.winner.is_some());
            assert!(o.races_played >= 4 && o.races_played <= 7);
            assert!(o.points[0] < 25 || o.points[1] < 25);
        }
    }

    #[test]
    fn alternating_close_match_goes_to_seven() {
        // A wins 4-3 every race: 4*6 = 24 after six, 28 after seven.
        let o = play_match(&Rules::default(), |_| [4, 3]);
        assert_eq!(o.races_played, 7);
        assert_eq!(o.points, [28, 21]);
        assert_eq!(o.winner, Some(Team::A));
    }

    #[test]
    fn draw_only_without_a_target() {
        let r = Rules {
            target: 1000,
            ..Rules::default()
        };
        let o = play_match(&r, |k| if k % 2 == 0 { [7, 0] } else { [0, 7] });
        assert_eq!(o.races_played, 7);
        assert_eq!(o.winner, Some(Team::A)); // 28 vs 21
        let r = Rules {
            target: 1000,
            max_races: 2,
            ..Rules::default()
        };
        let o = play_match(&r, |k| if k % 2 == 0 { [7, 0] } else { [0, 7] });
        assert_eq!(o.winner, None);
        assert!(!o.reached_target);
    }
}
