#!/bin/bash
# As job.sh, for train_small.py: all kept versions of one model. $2 is the model.
set -euo pipefail
run=$1 name=$2
work=/tmp/work
mkdir -p "$work/out"
cd "$work"
cp -r "$run/in/." .
nvidia-smi
pip install -q --no-input --break-system-packages -r requirements-train.txt
tar xzf llama.cpp.tar.gz
printf '%s\n' full-3e-5 full-1e-4 lora-2e-4 |
  xargs -P 3 -I WAY python train_small.py "$name" WAY --data examples --out out/WAY "${@:3}"
for d in out/*; do
  way=$(basename "$d")
  cp "$d/log.json" "$run/$way.json"
  for kind in loss right last; do
    python llama.cpp/convert_hf_to_gguf.py "$d/$kind" --outtype q8_0 --outfile "$way-$kind.gguf"
    cp "$way-$kind.gguf" "$run/"
  done
done
echo "done"
