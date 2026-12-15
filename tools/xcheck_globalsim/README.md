# Model-vs-model cross-check with GlobalSim

GlobalSim (github.com/daftuyda/GlobalSim, AGPL, v77, commit 80b54ca) is an independent engine.
Agreement here means two engines agree; it is NOT validation against the real game.

Setup: skill-less GM pooled middle-band builds (tools/gm_templates.py, rounded), Great mood,
all aptitudes A, Sunny/Good/Spring, gates shuffled per race. Lobbies: team A in
{R0F1P2L1E1, R1F0P2L1E1, R2F0P1L1E1} x team B in {R0F1P2L1E1, R1F0P2L1E1} (0-3 Runaways),
on Nakayama 2000 (10504), Tokyo 2400 (10606), Hanshin 1600 (10903), 2,000 races each per engine.
Seeds cannot be shared across engines, so the comparison is per (course, Runaways in lobby, style)
rates: mean place, win, top 3, spot-struggle entry, HP out.

    ./target/release/draft5v5 run configs/draft5v5/xcheck_globalsim.json --out ours --smoke
    python3 -I tools/xcheck_globalsim/gs_gen.py 2000 gs.jsonl gs.meta   # edit the GlobalSim path inside
    <GlobalSim>/target/release/race_engine_rs_v2 < gs.jsonl > gs.out
    python3 -I tools/xcheck_globalsim/xcmp.py > xcheck_summary.csv      # run from the folder holding ours/, gs.out, gs.meta

Result (2026-12-15): 216 rate comparisons, 1 beyond 3 standard errors (about 0.6 expected by chance);
largest gap 2.8 points (Nakayama 2000, 3 Runaways, End top-3); mean place within 0.13 everywhere.
Finish times are not compared: the two engines report different clocks.
