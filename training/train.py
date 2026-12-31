"""Fine-tunes the model with LoRA, and writes the merged model. Needs a GPU with about 24 GB.

    python3 train.py --data data/examples --out OUT [--epochs 2]

The base is the unquantized version of the model kirja uses, which was trained to be quantized to Q4_0.
"""

import argparse
import json
import math
import random
from pathlib import Path

import torch
from peft import LoraConfig, get_peft_model
from transformers import AutoModelForMultimodalLM, AutoTokenizer

BASE = "google/gemma-4-E2B-it-qat-q4_0-unquantized"
REVISION = "6befbaca7398925921802abd1f277b495b78b738"
LAYERS = r".*language_model.*\.(q_proj|k_proj|v_proj|o_proj|gate_proj|up_proj|down_proj)"


def tokens_of(tokenizer, example):
    """The prompt and the answer in the same pieces as `model-helper/src/main.rs` makes them. Only the
    number of the account and the end are learned, as the rest is given to the model."""

    def ids(text):
        return tokenizer(text, add_special_tokens=False)["input_ids"]

    user, answer = (m["content"] for m in example["messages"])
    instructions, line, question = user.rpartition("\nOsto: ")
    prompt = [tokenizer.bos_token_id]
    prompt += ids("<|turn>user\n") + ids(instructions + "\n") + ids(line[1:] + question)
    prompt += ids("<turn|>\n<|turn>model\nTili: ")
    return prompt, ids(answer.removeprefix("Tili: ")) + ids("<turn|>")


def batches(examples, size, rng=None):
    """Examples of about the same length together."""
    ordered = sorted(examples, key=lambda e: len(e[0]) + (rng.random() * 40 if rng else 0))
    made = [ordered[i : i + size] for i in range(0, len(ordered), size)]
    if rng:
        rng.shuffle(made)
    return made


def answer_logits(model, batch, pad):
    """The logits for each token of the answers, and the answers. -100 is not an answer."""
    longest = max(len(p) + len(a) for p, a in batch)
    keep = max(len(a) for _, a in batch)
    rows, mask, labels = [], [], []
    for prompt, answer in batch:
        empty = longest - len(prompt) - len(answer)
        rows.append([pad] * empty + prompt + answer)
        mask.append([0] * empty + [1] * (len(prompt) + len(answer)))
        labels.append([-100] * (keep - len(answer)) + answer)
    logits = model(
        input_ids=torch.tensor(rows, device=model.device),
        attention_mask=torch.tensor(mask, device=model.device),
        logits_to_keep=keep + 1,
        use_cache=False,
    ).logits[:, :-1]
    return logits.float(), torch.tensor(labels, device=model.device)


def loss_of(logits, labels):
    return torch.nn.functional.cross_entropy(logits.flatten(0, 1), labels.flatten(), ignore_index=-100)


@torch.no_grad()
def check(model, examples, size, pad):
    """The average loss, and how many answers are all right."""
    model.eval()
    loss = right = 0
    for batch in batches(examples, size):
        logits, labels = answer_logits(model, batch, pad)
        loss += loss_of(logits, labels).item() * len(batch)
        right += ((logits.argmax(-1) == labels) | (labels == -100)).all(-1).sum().item()
    model.train()
    return loss / len(examples), right / len(examples)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--data", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--base", default=BASE)
    parser.add_argument("--revision", default=REVISION)
    parser.add_argument("--epochs", type=int, default=2)
    parser.add_argument("--batch", type=int, default=8)
    parser.add_argument("--rate", type=float, default=1e-4)
    parser.add_argument("--rank", type=int, default=16)
    parser.add_argument("--steps", type=int, help="stop early, for trying it out")
    args = parser.parse_args()

    torch.manual_seed(290)
    rng = random.Random(290)
    tokenizer = AutoTokenizer.from_pretrained(args.base, revision=args.revision or None)
    device = "cuda" if torch.cuda.is_available() else "cpu"
    model = AutoModelForMultimodalLM.from_pretrained(args.base, revision=args.revision or None, dtype=torch.bfloat16)
    model = model.to(device)
    # Only the text part is trained: the photos are read with the untouched image part.
    lora = LoraConfig(r=args.rank, lora_alpha=2 * args.rank, lora_dropout=0.05, target_modules=LAYERS)
    model = get_peft_model(model, lora)
    model.print_trainable_parameters()
    model.enable_input_require_grads()
    model.gradient_checkpointing_enable(gradient_checkpointing_kwargs={"use_reentrant": False})

    def read(split):
        lines = (args.data / f"{split}.jsonl").read_text("utf-8").splitlines()
        return [tokens_of(tokenizer, json.loads(line)) for line in lines]

    train, validation = read("train"), read("validation")
    pad = tokenizer.pad_token_id
    trained = [p for p in model.parameters() if p.requires_grad]
    # The small weights are kept exact, or the small steps would be rounded away.
    for p in trained:
        p.data = p.data.float()
    optimizer = torch.optim.AdamW(trained, lr=args.rate, weight_decay=0.01)
    total = args.steps or args.epochs * math.ceil(len(train) / args.batch)
    warmup = max(1, total // 20)

    def rate(step):
        done = (step - warmup) / max(1, total - warmup)
        return (step + 1) / warmup if step < warmup else 0.5 * (1 + math.cos(math.pi * min(1, done)))

    schedule = torch.optim.lr_scheduler.LambdaLR(optimizer, rate)
    log = [dict(zip(("loss", "right"), check(model, validation, args.batch, pad)), step=0)]
    print(log[-1], flush=True)
    best, step = math.inf, 0
    model.train()
    while step < total:
        for batch in batches(train, args.batch, rng):
            with torch.autocast(device, dtype=torch.bfloat16):
                logits, labels = answer_logits(model, batch, pad)
            loss = loss_of(logits.float(), labels)
            loss.backward()
            torch.nn.utils.clip_grad_norm_(trained, 1.0)
            optimizer.step()
            schedule.step()
            optimizer.zero_grad(set_to_none=True)
            step += 1
            if step % 25 == 0:
                print(f"step {step}/{total} loss {loss.item():.3f}", flush=True)
            if step % max(1, total // 8) == 0 or step == total:
                log.append(dict(zip(("loss", "right"), check(model, validation, args.batch, pad)), step=step))
                print(log[-1], flush=True)
                # More training after this would only teach the examples by heart.
                if log[-1]["loss"] < best:
                    best = log[-1]["loss"]
                    model.save_pretrained(args.out / "adapter")
            if step == total:
                break
    (args.out / "log.json").write_text(json.dumps(log, indent=1))

    del model, optimizer, trained
    from peft import PeftModel

    model = AutoModelForMultimodalLM.from_pretrained(args.base, revision=args.revision or None, dtype=torch.bfloat16)
    model = PeftModel.from_pretrained(model, args.out / "adapter").merge_and_unload()
    model.save_pretrained(args.out / "merged")
    from transformers import AutoProcessor

    AutoProcessor.from_pretrained(args.base, revision=args.revision or None).save_pretrained(args.out / "merged")


if __name__ == "__main__":
    main()
