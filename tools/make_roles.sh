#!/bin/sh
# Regenerate every registered role variant (D1). Usage: tools/make_roles.sh THEN_GM_OUT NOW_GM_OUT
# THEN_GM_OUT / NOW_GM_OUT: tools/gm_templates.py outputs of the Grand Live (Then) and Grandmasters (Now) logs.
set -e
SPLIT=configs/draft5v5/holdout_split_v1.json
OUT=configs/draft5v5/roles
for meta in then now; do
  if [ $meta = then ]; then d=$1; u=configs/draft5v5/drafter_umas_then.json; else d=$2; u=configs/draft5v5/drafter_umas.json; fi
  run() { python3 -I tools/build_roles.py "$d" $SPLIT $meta $OUT/${meta}_$1.json $OUT/${meta}_$1_support.json --drafter-umas $u $2; }
  run representative ""
  run share40 "--min-share 0.4"
  run share60 "--min-share 0.6"
  run observed_kit "--kit observed"
  run equal_budget "--family equal_budget"
  run low_resource "--family low_resource"
  run specialist "--family specialist"
done
