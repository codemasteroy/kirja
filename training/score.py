"""Asks a model about the test examples, with the program and prompts of the app.

    python3 score.py ../target/release/kirja-model MODEL.gguf [--size 300]

Only examples with kirja's own charts are used: another chart for each would take 10 s to read.
"""

import argparse
import json
import random
import subprocess
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
QUESTION = "\nOsto: "


def ask(process, message):
    process.stdin.write(json.dumps(message, ensure_ascii=False) + "\n")
    process.stdin.flush()
    line = process.stdout.readline()
    if not line:
        raise SystemExit("the model stopped")
    return json.loads(line)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("helper")
    parser.add_argument("model")
    parser.add_argument("--examples", type=Path, default=HERE / "data" / "examples" / "test.jsonl")
    parser.add_argument("--size", type=int, default=300)
    parser.add_argument("--details", action="store_true")
    args = parser.parse_args()

    examples = [json.loads(line) for line in args.examples.read_text("utf-8").splitlines()]
    # Evenly from each concept, and each seller once.
    by_concept, seen = defaultdict(list), set()
    for e in examples:
        if not e["varied"] and e["seller"] not in seen:
            seen.add(e["seller"])
            by_concept[e["concept"]].append(e)
    rng = random.Random(1)
    each = -(-args.size // len(by_concept))
    chosen = [e for some in by_concept.values() for e in rng.sample(some, min(each, len(some)))]
    by_chart = defaultdict(list)
    for e in chosen:
        instructions, _, text = e["messages"][0]["content"].rpartition(QUESTION)
        by_chart[instructions + "\n"].append((text, e))

    answers = []
    for instructions, asked in by_chart.items():
        lines = instructions.partition("Tilikartta:\n")[2].splitlines()
        start = {
            "model": args.model,
            "photo_readers": None,
            "instructions": instructions,
            "choices": [line.split()[0] for line in lines if line],
        }
        with subprocess.Popen(
            [args.helper], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, encoding="utf-8"
        ) as process:
            ready = ask(process, start)
            if ready != "Ready":
                raise SystemExit(f"the model did not start: {ready}")
            for text, e in asked:
                reply = ask(process, {"Choose": QUESTION.strip() + " " + text})
                if "Choice" not in reply:
                    raise SystemExit(f"no answer to {text}: {reply}")
                answer = reply["Choice"]
                right = e["messages"][1]["content"].removeprefix("Tili: ")
                answers.append((e["concept"], answer["choice"] == right, answer["confidence"]))
                if args.details:
                    print(answer["choice"] == right, answer["confidence"], answer["choice"], right, text, sep="\t")
            process.stdin.close()

    print(f"Right: {sum(a[1] for a in answers)}/{len(answers)}")
    for least in (500, 700, 900, 950):
        shown = [a for a in answers if a[2] >= least]
        print(f"Confidence {least}: shown {len(shown)}, right {sum(a[1] for a in shown)}")
    total, right = Counter(a[0] for a in answers), Counter(a[0] for a in answers if a[1])
    for concept in total:
        print(f"{concept}\t{right[concept]}/{total[concept]}")


if __name__ == "__main__":
    main()
