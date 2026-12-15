import json, csv, collections as C, sys
def nrw(a,b): return int(a[1])+int(b[1])
agg = {'ours': C.defaultdict(lambda: C.Counter()), 'gs': C.defaultdict(lambda: C.Counter())}
rows = (l for l in open('ours/race_runners.csv') if not l.startswith('#'))
for r in csv.DictReader(rows):
    k = (r['course'], nrw(r['comp_a'], r['comp_b']), r['style'])
    a = agg['ours'][k]; a['n'] += 1; a['place'] += int(r['place']); a['win'] += r['place'] == '1'
    a['spot'] += int(r['spot_struggle_count']) > 0; a['hpout'] += int(r['hp_empty']); a['time'] += float(r['finish_time'])
    a['top3'] += int(r['place']) <= 3
for lo, lm in zip(open('gs.out'), open('gs.meta')):
    o = json.loads(lo); course, ca, cb, rep, field = json.loads(lm)
    spot = {e['horseIndex'] for e in o['competitionEvents'] if e['type'] == 4}
    for i, res in enumerate(o['results']):
        k = (course, nrw(ca, cb), field[i][1]); a = agg['gs'][k]
        p = res['finishOrder'] + 1
        a['n'] += 1; a['place'] += p; a['win'] += p == 1; a['top3'] += p <= 3
        a['spot'] += i in spot; a['hpout'] += res['hpEmptyOnRace']; a['time'] += res['finishTimeRaw']
w = csv.writer(sys.stdout)
w.writerow(['course','runaways_in_lobby','style','n','mean_place_ours','mean_place_gs','win_ours','win_gs','top3_ours','top3_gs','spot_ours','spot_gs','hpout_ours','hpout_gs','time_ours','time_gs'])
for k in sorted(agg['ours']):
    o, g = agg['ours'][k], agg['gs'][k]
    f = lambda a, m: a[m] / a['n']
    w.writerow(list(k) + [o['n']] + [f'{f(o,m):.3f}' if m != 'place' else f'{f(o,m):.2f}' for m in []] +
               [x for m in ('place','win','top3','spot','hpout','time') for x in (f'{f(o,m):.3f}', f'{f(g,m):.3f}')])
