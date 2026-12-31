#!/bin/bash
# Runs in the container of the Vertex job. $1 is the folder of the run in the bucket.
set -euo pipefail
run=$1
work=/tmp/work
mkdir -p "$work/out"
cd "$work"
cp -r "$run/in/." .
nvidia-smi
# The container is thrown away, so its own Python can be changed.
pip install -q --no-input --break-system-packages -r requirements-train.txt
python train.py --data examples --out out "${@:2}"
cp -r out/adapter out/log.json "$run/"
tar xzf llama.cpp.tar.gz
python llama.cpp/convert_hf_to_gguf.py out/merged --outtype f16 --outfile f16.gguf
rm -rf out/merged
python quantize.py f16.gguf q4.gguf
cp q4.gguf "$run/kirja-gemma-4-E2B-Q4_0.gguf"
sha256sum q4.gguf | cut -d' ' -f1 > "$run/sha256"
echo "done"
