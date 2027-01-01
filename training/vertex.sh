#!/bin/bash
# Trains on one GPU in Vertex AI. It costs money: an NVIDIA L4 about 1 to 1.60 dollars an hour, and an A100,
# which is faster, about 4.40 (12/2026).
#
#   [GPU=a100] training/vertex.sh PROJECT NAME [options of train.py]
#
# Needs `gcloud auth login`, billing, and a quota of one "Custom model training Nvidia L4 GPUs" (or
# A100) in the region. The job is stopped after $HOURS hours. The model is left in gs://PROJECT-models/NAME.
set -euo pipefail
cd "$(dirname "$0")"
project=$1 name=$2
shift 2
region=europe-west4
hours=${HOURS:-4}
bucket=$project-models
account=trainer@$project.iam.gserviceaccount.com
# pytorch/pytorch:2.14.1-cuda12.6-cudnn9-runtime, through a copy that Google keeps.
image=$region-docker.pkg.dev/$project/dockerhub/pytorch/pytorch@sha256:1262abc856a428933c0477b4be87079173a0b087b7691c47fcb396b7b5775c56
llama=7b923e60af99239b876f33c192b736623ab573cf
case ${GPU:-l4} in
  l4) machine=g2-standard-8 gpu=NVIDIA_L4 ;;
  a100) machine=a2-highgpu-1g gpu=NVIDIA_TESLA_A100 ;;
  *) echo "GPU can be l4 or a100" >&2; exit 1 ;;
esac
[[ $name =~ ^[a-z0-9-]+$ ]] || { echo "the name can have a-z, 0-9 and -" >&2; exit 1; }

gcloud services enable aiplatform.googleapis.com storage.googleapis.com iam.googleapis.com \
  artifactregistry.googleapis.com --project "$project"
gcloud storage buckets describe "gs://$bucket" --project "$project" >/dev/null 2>&1 ||
  gcloud storage buckets create "gs://$bucket" --project "$project" --location "$region" \
    --uniform-bucket-level-access --public-access-prevention
gcloud artifacts repositories describe dockerhub --project "$project" --location "$region" >/dev/null 2>&1 ||
  gcloud artifacts repositories create dockerhub --project "$project" --location "$region" \
    --repository-format docker --mode remote-repository --remote-docker-repo DOCKER-HUB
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
gcloud storage cp -r "${JOB:-job.sh}" train.py train_small.py quantize.py requirements-train.txt "$work/llama.cpp.tar.gz" \
  "$work/examples" "gs://$bucket/$name/in/"

args=""
for a in "/gcs/$bucket/$name/in/${JOB:-job.sh}" "/gcs/$bucket/$name" "$@"; do args+="        - \"$a\""$'\n'; done
cat > "$work/job.yaml" <<YAML
workerPoolSpecs:
  - machineSpec:
      machineType: $machine
      acceleratorType: $gpu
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
# The copy fetches the image when it is first asked for, but Vertex AI only looks if it is there.
printf 'header = "Authorization: Bearer %s"\n' "$(gcloud auth print-access-token)" |
  curl -sSf -K - -o /dev/null -H "Accept: application/vnd.docker.distribution.manifest.v2+json" \
    "https://$region-docker.pkg.dev/v2/$project/dockerhub/pytorch/pytorch/manifests/${image#*@}"
gcloud ai custom-jobs create --project "$project" --region "$region" --display-name "$name" \
  --config "$work/job.yaml"
