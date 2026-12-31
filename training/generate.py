"""Makes the examples for training the model that suggests accounts. See README.md.

    cargo run -p kirja-suggest --example charts > training/data/charts.json
    python3 generate.py
"""

import argparse
import csv
import hashlib
import json
import random
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

import municipal

HERE = Path(__file__).resolve().parent
DATA = HERE / "data"

# Only companies and associations: the name of a sole trader is personal data. Ky and Ay are left
# out too, because they are usually named after a person.
FORM = re.compile(r"(?<!\w)(oyj|oy|abp|ab|osk|osuuskunta|ry|r\.y\.|rf|ltd|gmbh|inc)(?!\w)\.?", re.I)
PERSON = re.compile(r"(?<!\w)(tmi|t:mi|toiminimi|ky|ay|kb|yksityi\w*|yksityinen|kuolinpesä|kp)(?!\w)", re.I)
# Hidden by the publisher, or not a name.
HIDDEN = re.compile(r"salattu|salassa|tietosuoja|ei julkai|\*\*|xxx|\d{6}[-+A]", re.I)

CITIES = ["Helsinki", "Espoo", "Tampere", "Vantaa", "Oulu", "Turku", "Jyväskylä", "Kuopio", "Lahti", "Pori"]
COMMON_WORDS = {"as", "asunto", "kiinteistö", "suomen", "the"}
MAX_TEXT = 200


def is_company(name):
    return bool(FORM.search(name)) and not PERSON.search(name) and not HIDDEN.search(name)


class People:
    """Tells which companies are named after a person, such as `Taksi Matti Meikäläinen Oy`."""

    def __init__(self, first, last):
        self.first, self.last = first, last

    def is_in(self, name):
        name = FORM.sub(" ", name)
        # The last word and one or two initials: `Meikäläinen M. J.`
        end = re.search(r"([^\W\d_]{2,})((?:\s+[^\W\d_]\b\.?){1,2})\s*$", name)
        if end and end[1].lower() in self.last:
            return True
        words = re.findall(r"[^\W\d_]+", name.lower())
        # Without an initial in the middle: `Matti J Meikäläinen`.
        whole = [w for w in words if len(w) > 1]
        for a, b in [*zip(words, words[1:]), *zip(whole, whole[1:])]:
            if a in self.first and b in self.last or a in self.last and b in self.first:
                return True
            # An initial: `E. Meikäläinen`. "K" alone is common in the names of shops.
            if len(a) == 1 and b in self.last and re.search(rf"(?<!\w){a}\. ?{b}", name, re.I):
                return True
        return False


def key_of(name):
    """The same for `ELISA OYJ` and `Elisa Oyj`."""
    return " ".join(re.sub(r"[^\w]+", " ", FORM.sub(" ", name.lower())).split())


def load_concepts():
    concepts = json.loads((HERE / "concepts.json").read_text("utf-8"))
    for c in concepts:
        c["rules"] = [{k: re.compile(v, re.I) for k, v in rule.items()} for rule in c["rules"]]
    return concepts


def concept_of(concepts, supplier, account):
    """The name of the first concept a purchase belongs to, or None."""
    for c in concepts:
        for rule in c["rules"]:
            if (
                rule["account"].search(account)
                and ("supplier" not in rule or rule["supplier"].search(supplier))
                and ("not_supplier" not in rule or not rule["not_supplier"].search(supplier))
            ):
                return c["name"]
    return None


def suppliers(purchases, concepts, people, min_publishers, min_share):
    """The suppliers whose purchases are understood: {key: {name, votes}}.

    Each publisher has one vote for a supplier, split by how it booked the rows, so that a big city
    doesn't decide alone. The votes are kept as they are: a supplier that is booked in two ways gives
    both answers, and the model learns to be less sure of it.
    """
    votes, names = defaultdict(lambda: defaultdict(Counter)), defaultdict(Counter)
    for publisher, pairs in purchases.items():
        for name, account, rows in pairs:
            key = key_of(name)
            if len(key) < 2 or not is_company(name) or people.is_in(name):
                continue
            names[key][name] += rows
            votes[key][publisher][concept_of(concepts, name, account)] += rows
    # Local utilities sell to one municipality, so their names are enough.
    local = {c["name"]: re.compile(c["local"], re.I) for c in concepts if "local" in c}
    found = {}
    for key, by_publisher in sorted(votes.items()):
        shares = Counter()
        for booked in by_publisher.values():
            total = sum(booked.values())
            for concept, rows in booked.items():
                shares[concept] += rows / total / len(by_publisher)
        # Bookings that kirja's charts have no account for can't be taught. If they are common, the
        # rest would give a wrong picture of the supplier.
        known = {c: s for c, s in shares.items() if c and s >= 0.2}
        if sum(known.values()) < min_share:
            continue
        if len(by_publisher) < min_publishers and not all(c in local and local[c].search(key) for c in known):
            continue
        name = max(sorted(names[key]), key=lambda n: (names[key][n], not n.isupper()))
        found[key] = {"name": name, "votes": known, "publishers": len(by_publisher)}
    # Sellers that small companies buy from and municipalities seldom do, written by hand. If there are
    # enough purchases, they decide, also when they are too mixed to be used.
    for c in concepts:
        for name in c.get("sellers", []):
            if len(votes.get(key_of(name), ())) < min_publishers:
                found[key_of(name)] = {"name": name, "votes": {c["name"]: 1.0}, "publishers": 0}
    return found


def split_of(key):
    """By the first word of the supplier, so that the test has only suppliers that the training doesn't,
    also when a company has many names."""
    first = key.split()[0]
    group = "lassila" if key.startswith("l t ") else key if first in COMMON_WORDS else first
    part = int.from_bytes(hashlib.sha256(group.encode()).digest()[:4], "big") % 10
    return {0: "test", 1: "validation"}.get(part, "train")


def purchase_text(rng, name, concept):
    """What a bank statement or a receipt could say about the purchase."""
    if rng.random() < 0.4:
        name = " ".join(FORM.sub(" ", name).split()).strip(" ,.-/") or name
    kind = rng.random()
    if kind < 0.2:
        # A card payment.
        text = f"{name} {rng.choice(CITIES)}".upper()
    elif kind < 0.45:
        text = name
    elif kind < 0.7:
        text = f"{name} — {rng.choice(['Lasku', 'Laskunro', 'Viite', 'Asiakasnro'])} {rng.randint(1000, 99999999)}"
    else:
        text = f"{name} — {rng.choice(concept['items'])}"
    return (text.upper() if rng.random() < 0.15 else text)[:MAX_TEXT]


def varied_chart(rng, accounts, answer, synonyms):
    """A chart as another company could have it: other numbers and names, and fewer accounts. The
    answer must come from the names, not from a number learned by heart. Returns it and the new
    number of the answer."""
    kept = [a for a in accounts if a["code"] == answer or rng.random() > 0.3]
    digits = rng.choice([4, 4, 4, 5, 6])
    first = 10 ** (digits - 1)
    numbers = sorted(rng.sample(range(4 * first, 10 * first), len(kept)))
    chart, code = [], None
    for account, number in zip(kept, numbers):
        other = synonyms.get(account["code"])
        # Two accounts with the same name would make the answer a guess.
        other = [n for n in other or [] if n not in [a["name"] for a in chart]]
        name = rng.choice(other) if other and rng.random() < 0.5 else account["name"]
        chart.append({"code": str(number), "name": name})
        if account["code"] == answer:
            code = str(number)
    return chart, code


class Prompts:
    """The prompts, exactly as kirja writes them."""

    def __init__(self, dump):
        self.charts = {c["name"]: c["accounts"] for c in dump["charts"]}
        first = dump["charts"][0]
        self.start = first["instructions"].partition(self.lines(first["accounts"]))[0]
        self.question_start = dump["question"].removesuffix("Myyjä Oy")
        for c in dump["charts"]:
            if self.instructions(c["accounts"]) != c["instructions"]:
                sys.exit(f"the prompt of {c['name']} differs from the app's: update generate.py")

    @staticmethod
    def lines(accounts):
        return "".join(f"{a['code']} {a['name']}\n" for a in accounts)

    def instructions(self, accounts):
        return f"{self.start}{self.lines(accounts)}\n"

    def user(self, accounts, text):
        return self.instructions(accounts) + self.question_start + text


def check_concepts(concepts, charts):
    codes = {name: {a["code"] for a in accounts} for name, accounts in charts.items()}
    for c in concepts:
        for chart, code in c["accounts"].items():
            if code not in codes[chart]:
                sys.exit(f"concepts.json: {c['name']} has account {code}, which is not in {chart}")


def examples(rng, found, concepts, prompts, per_supplier, max_per_concept, min_per_concept):
    by_name = {c["name"]: c for c in concepts}
    synonyms = {chart: {} for chart in prompts.charts}
    for c in concepts:
        for chart, code in c["accounts"].items():
            # Only names that suit all of the account: "Sähkö" is not one if it has the water too.
            others = synonyms[chart].get(code, c["synonyms"])
            synonyms[chart][code] = [s for s in others if s in c["synonyms"]]
    for split in ("train", "validation", "test"):
        count = Counter()
        # The handwritten ones only teach: in the test they would measure what their writer thinks.
        keys = [k for k, s in found.items() if (split_of(k) if s["publishers"] else "train") == split]
        # In training, the rare concepts get more examples of each supplier. In the others, many of one
        # supplier would only measure how well that one is known.
        is_train = split == "train"
        for turn in range(per_supplier * 8 if is_train else 2):
            limit = (max_per_concept if turn < per_supplier else min_per_concept) // (1 if is_train else 8)
            rng.shuffle(keys)
            for key in keys:
                supplier = found[key]
                votes = supplier["votes"]
                # The limit is for the main concept of the supplier. If it were for the one drawn, a
                # full concept would leave only the other answers of its suppliers.
                main = max(votes, key=votes.get)
                if count[main] >= limit:
                    continue
                count[main] += 1
                concept = by_name[rng.choices(list(votes), list(votes.values()))[0]]
                chart_name = rng.choice(sorted(concept["accounts"]))
                chart, code = prompts.charts[chart_name], concept["accounts"][chart_name]
                is_varied = rng.random() < 0.5
                if is_varied:
                    chart, code = varied_chart(rng, chart, code, synonyms[chart_name])
                yield split, {
                    "messages": [
                        {"role": "user", "content": prompts.user(chart, purchase_text(rng, supplier["name"], concept))},
                        {"role": "assistant", "content": f"Tili: {code}"},
                    ],
                    "seller": supplier["name"],
                    "concept": concept["name"],
                    "chart": chart_name,
                    "varied": is_varied,
                }


def csv_text(value):
    """So that a spreadsheet doesn't take a name for a formula."""
    return "'" + value if value[:1] in ("=", "+", "-", "@") else value


def write_review(path, rng, found, concepts, size):
    """A sample for an accountant to check, evenly from each concept."""
    by_concept = defaultdict(list)
    for key, s in found.items():
        by_concept[max(s["votes"], key=s["votes"].get)].append(s)
    with open(path, "w", encoding="utf-8-sig", newline="") as f:
        out = csv.writer(f, delimiter=";", quoting=csv.QUOTE_ALL)
        charts = sorted({chart for c in concepts for chart in c["accounts"]})
        out.writerow(["Myyjä", "Laji", "Osuus %", "Julkaisijoita", *charts, "Oikein (k/e)", "Huomautus"])
        for c in concepts:
            some = by_concept[c["name"]]
            for s in rng.sample(some, min(size, len(some))):
                share = round(100 * s["votes"][c["name"]])
                codes = [c["accounts"].get(chart, "") for chart in charts]
                out.writerow([csv_text(s["name"]), c["name"], share, s["publishers"], *codes, "", ""])


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--charts", type=Path, default=DATA / "charts.json")
    parser.add_argument("--out", type=Path, default=DATA / "examples")
    parser.add_argument("--seed", type=int, default=290)
    parser.add_argument("--min-publishers", type=int, default=3, help="how many must have bought from a supplier")
    parser.add_argument("--min-share", type=float, default=0.6, help="how much of its purchases must be understood")
    parser.add_argument("--per-supplier", type=int, default=6)
    parser.add_argument("--max-per-concept", type=int, default=1200)
    parser.add_argument("--min-per-concept", type=int, default=400, help="where the suppliers are enough for it")
    args = parser.parse_args()

    concepts = load_concepts()
    prompts = Prompts(json.loads(args.charts.read_text("utf-8")))
    check_concepts(concepts, prompts.charts)
    purchases, first, last = municipal.load()
    found = suppliers(purchases, concepts, People(first, last), args.min_publishers, args.min_share)

    rng = random.Random(args.seed)
    made = defaultdict(list)
    limits = args.per_supplier, args.max_per_concept, args.min_per_concept
    for split, example in examples(rng, found, concepts, prompts, *limits):
        made[split].append(example)
    args.out.mkdir(parents=True, exist_ok=True)
    for split, some in made.items():
        rng.shuffle(some)
        with open(args.out / f"{split}.jsonl", "w", encoding="utf-8") as f:
            f.writelines(json.dumps(e, ensure_ascii=False) + "\n" for e in some)
    write_review(args.out / "review.csv", rng, found, concepts, 15)

    print(f"Suppliers: {len(found)}")
    print("Concept\t" + "\t".join(made))
    counts = {split: Counter(e["concept"] for e in some) for split, some in made.items()}
    for c in concepts:
        print(c["name"] + "\t" + "\t".join(str(counts[split][c["name"]]) for split in made))
    print("total\t" + "\t".join(str(len(some)) for some in made.values()))


if __name__ == "__main__":
    main()
