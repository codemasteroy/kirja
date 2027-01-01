"""Fine-tunes a 270M model in one way, and writes it. Needs a GPU.

    python3 train_small.py functiongemma full-3e-5 --data data/examples --out OUT [--epochs 3]

Three steps are kept: the lowest validation loss, the most right answers in validation, and the last. The test examples are never read here.
Google's own repositories need a login, so the weights come from the copies by Unsloth.
"""

import argparse
import copy
import json
import math
import random
from pathlib import Path

import torch
from huggingface_hub import snapshot_download
from peft import LoraConfig, get_peft_model
from transformers import AutoModelForCausalLM, AutoTokenizer

from train import answer_logits, batches, check, loss_of

MODELS = {
    "functiongemma": ("unsloth/functiongemma-270m-it", "79eaaa84125b897f5a0ad6638362b864fec813ad"),
    "gemma3": ("unsloth/gemma-3-270m-it", "23cf460f6bb16954176b3ddcc8d4f250501458a9"),
}
# All weights with two learning rates, and LoRA as with the large model.
WAYS = {"full-3e-5": (3e-5, None), "full-1e-4": (1e-4, None), "lora-2e-4": (2e-4, 16)}
TOKENIZER = ["tokenizer*", "added_tokens.json", "special_tokens_map.json"]
LAYERS = ["q_proj", "k_proj", "v_proj", "o_proj", "gate_proj", "up_proj", "down_proj"]


def tokens_of(tokenizer, example):
    """As in `train.py`, with the turn marks of Gemma 3."""

    def ids(text):
        return tokenizer(text, add_special_tokens=False)["input_ids"]

    user, answer = (m["content"] for m in example["messages"])
    instructions, line, question = user.rpartition("\nOsto: ")
    prompt = [tokenizer.bos_token_id]
    prompt += ids("<start_of_turn>user\n") + ids(instructions + "\n") + ids(line[1:] + question)
    prompt += ids("<end_of_turn>\n<start_of_turn>model\nTili: ")
    return prompt, ids(answer.removeprefix("Tili: ")) + ids("<end_of_turn>")


def train(name, way, args, examples, validation, pad):
    base, revision = MODELS[name]
    speed, rank = WAYS[way]
    torch.manual_seed(290)
    rng = random.Random(290)
    device = "cuda" if torch.cuda.is_available() else "cpu"
    model = AutoModelForCausalLM.from_pretrained(base, revision=revision, dtype=torch.float32).to(device)
    if rank:
        model = get_peft_model(
            model, LoraConfig(r=rank, lora_alpha=2 * rank, lora_dropout=0.05, target_modules=LAYERS)
        )
    trained = [p for p in model.parameters() if p.requires_grad]
    optimizer = torch.optim.AdamW(trained, lr=speed, weight_decay=0.01)
    total = args.steps or args.epochs * math.ceil(len(examples) / args.batch)
    warmup = max(1, total // 20)

    def rate(step):
        done = (step - warmup) / max(1, total - warmup)
        return (step + 1) / warmup if step < warmup else 0.5 * (1 + math.cos(math.pi * min(1, done)))

    schedule = torch.optim.lr_scheduler.LambdaLR(optimizer, rate)
    log, best, kept, step = [], {}, {}, 0

    def measure():
        with torch.autocast(device, dtype=torch.bfloat16):
            loss, right = check(model, validation, args.batch, pad)
        log.append({"loss": loss, "right": right, "step": step})
        print(name, way, log[-1], flush=True)
        better = [k for k, v in (("loss", -loss), ("right", right), ("last", step)) if v > best.get(k, (-math.inf,))[0]]
        if step:
            now = {n: p.detach().cpu().clone() for n, p in model.named_parameters() if p.requires_grad}
            for k in better:
                best[k] = ({"loss": -loss, "right": right, "last": step}[k], step)
                kept[k] = now

    measure()
    model.train()
    while step < total:
        for batch in batches(examples, args.batch, rng):
            with torch.autocast(device, dtype=torch.bfloat16):
                logits, labels = answer_logits(model, batch, pad)
            loss = loss_of(logits.float(), labels)
            loss.backward()
            torch.nn.utils.clip_grad_norm_(trained, 1.0)
            optimizer.step()
            schedule.step()
            optimizer.zero_grad(set_to_none=True)
            step += 1
            if step % max(1, total // 12) == 0 or step == total:
                measure()
            if step == total:
                break
    made = {}
    for k, weights in kept.items():
        one = copy.deepcopy(model).cpu()
        with torch.no_grad():
            for n, p in one.named_parameters():
                if n in weights:
                    p.copy_(weights[n])
        made[k] = (one.merge_and_unload() if rank else one), best[k][1]
    return made, log


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("model", choices=MODELS)
    parser.add_argument("way", choices=WAYS)
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--epochs", type=int, default=3)
    parser.add_argument("--batch", type=int, default=8)
    parser.add_argument("--steps", type=int, help="stop early, for trying it out")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)

    name, way = args.model, args.way
    base, revision = MODELS[name]
    tokenizer = AutoTokenizer.from_pretrained(base, revision=revision)
    for mark in ("<start_of_turn>", "<end_of_turn>"):
        assert len(tokenizer(mark, add_special_tokens=False)["input_ids"]) == 1, mark

    def read(split):
        lines = (args.data / f"{split}.jsonl").read_text("utf-8").splitlines()
        return [tokens_of(tokenizer, json.loads(line)) for line in lines]

    examples, validation = read("train"), read("validation")
    if args.steps:
        validation = validation[:16]
    made, log = train(name, way, args, examples, validation, tokenizer.pad_token_id)
    for kind, (model, _) in made.items():
        folder = args.out / kind
        model.to(torch.bfloat16).save_pretrained(folder)
        # The original files: transformers leaves out what the converter needs to know that the turn marks
        # are control tokens.
        snapshot_download(base, revision=revision, local_dir=folder, allow_patterns=TOKENIZER)
    (args.out / "log.json").write_text(json.dumps({"steps": {k: v[1] for k, v in made.items()}, "log": log}, indent=1))


if __name__ == "__main__":
    main()
