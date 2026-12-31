#!/bin/bash
# Trains on one NVIDIA L4 in Vertex AI. It costs money: about 1 to 1.60 dollars an hour (12/2026).
#
#   training/vertex.sh PROJECT NAME [options of train.py]
#
# Needs `gcloud auth login`, billing, and a quota of one "Custom model training Nvidia L4 GPUs" in the
# region. The job is stopped after $HOURS hours. The model is left in gs://PROJECT-models/NAME.
set -euo pipefail
cd "$(dirname "$0")"
project=$1 name=$2
shift 2
region=europe-west4
hours=${HOURS:-4}
bucket=$project-models
account=trainer@$project.iam.gserviceaccount.com
image=pytorch/pytorch:2.14.1-cuda12.6-cudnn9-runtime@sha256:1262abc856a428933c0477b4be87079173a0b087b7691c47fcb396b7b5775c56
llama=7b923e60af99239b876f33c192b736623ab573cf
[[ $name =~ ^[a-z0-9-]+$ ]] || { echo "the name can have a-z, 0-9 and -" >&2; exit 1; }

gcloud services enable aiplatform.googleapis.com storage.googleapis.com iam.googleapis.com --project "$project"
gcloud storage buckets describe "gs://$bucket" --project "$project" >/dev/null 2>&1 ||
  gcloud storage buckets create "gs://$bucket" --project "$project" --location "$region" \
    --uniform-bucket-level-access --public-access-prevention
# The libraries of the job come from the internet, so it can use only this bucket.
gcloud iam service-accounts describe "$account" --project "$project" >/dev/null 2>&1 || {
  gcloud iam service-accounts create trainer --project "$project" --display-name "Training jobs"
  sleep 10
}
gcloud storage buckets add-iam-policy-binding "gs://$bucket" --member "serviceAccount:$account" \
  --role roles/storage.objectUser >/dev/null

if gcloud storage ls "gs://$bucket/$name/" >/dev/null 2>&1; then
  echo "gs://$bucket/$name exists: use another name" >&2
  exit 1
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -sSfL "https://github.com/ggml-org/llama.cpp/archive/$llama.tar.gz" | tar xz -C "$work"
tar cz -C "$work" --transform "s,^llama.cpp-$llama,llama.cpp," \
  "llama.cpp-$llama"/{conversion,gguf-py,convert_hf_to_gguf.py} > "$work/llama.cpp.tar.gz"
mkdir "$work/examples"
cp data/examples/{train,validation}.jsonl "$work/examples/"
gcloud storage cp -r job.sh train.py quantize.py requirements-train.txt "$work/llama.cpp.tar.gz" \
  "$work/examples" "gs://$bucket/$name/in/"

args=""
for a in "/gcs/$bucket/$name/in/job.sh" "/gcs/$bucket/$name" "$@"; do args+="        - \"$a\""$'\n'; done
cat > "$work/job.yaml" <<YAML
workerPoolSpecs:
  - machineSpec:
      machineType: g2-standard-8
      acceleratorType: NVIDIA_L4
      acceleratorCount: 1
    replicaCount: 1
    diskSpec:
      bootDiskType: pd-ssd
      bootDiskSizeGb: 100
    containerSpec:
      imageUri: $image
      command: ["bash"]
      args:
$args
scheduling:
  timeout: $((hours * 3600))s
  disableRetries: true
serviceAccount: $account
YAML
gcloud ai custom-jobs create --project "$project" --region "$region" --display-name "$name" \
  --config "$work/job.yaml"
