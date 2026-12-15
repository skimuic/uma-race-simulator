import json, random, sys
settings = json.load(open('/home/user/ext/GlobalSim/examples/v77-settings.json'))
settings.pop('dataSignature', None); settings['retainAllFrames'] = False
STATS = {'runaway':(1476,847,1207,821,1185),'front':(1476,847,1207,821,1185),'pace':(1467,792,1212,809,1196),'late':(1460,810,1225,770,1150),'end':(1455,810,1247,734,1192)}
STRAT = {'runaway':'Oonige','front':'Nige','pace':'Senkou','late':'Sasi','end':'Oikomi'}
def slots(code):
    n = {c: int(code[i+1]) for i, c in enumerate(code) if c.isalpha()}
    out = []
    for k, name in (('R','runaway'),('F','front'),('P','pace'),('L','late'),('E','end')):
        out += [name]*n[k]
    return out
courses = [('nakayama_2000',10504),('tokyo_2400',10606),('hanshin_1600',10903)]
lobbies = [(a,b) for a in ['R0F1P2L1E1','R1F0P2L1E1','R2F0P1L1E1'] for b in ['R0F1P2L1E1','R1F0P2L1E1']]
reps = int(sys.argv[1]); out = open(sys.argv[2], 'w'); meta = open(sys.argv[3], 'w')
rng = random.Random(20261216)
for cname, cid in courses:
    for a, b in lobbies:
        field = [('A', s) for s in slots(a)] + [('B', s) for s in slots(b)]
        for rep in range(reps):
            order = list(range(10)); rng.shuffle(order)
            horses = []
            for gate, k in enumerate(order):
                team, st = field[k]; sp, sta, pw, gu, wi = STATS[st]
                horses.append(dict(speed=sp, stamina=sta, power=pw, guts=gu, wisdom=wi, strategy=STRAT[st],
                    distanceAptitude='A', surfaceAptitude='A', strategyAptitude='A', mood=2, skills=[], gateIndex=gate))
            req = dict(seed=rng.randrange(1, 2**31-1), courseId=cid, groundCondition='Good', weather='Sunny', season='Spring',
                       time='midday', horses=horses, omitFrames=True, **settings)
            out.write(json.dumps(req) + '\n')
            meta.write(json.dumps([cname, a, b, rep, [field[k] for k in order]]) + '\n')
