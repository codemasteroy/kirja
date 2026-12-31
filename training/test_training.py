"""python3 -m unittest test_training.py   (needs no downloads)"""

import json
import random
import tempfile
import unittest
from pathlib import Path

import generate as g
import municipal as m

ACCOUNTS = [
    {"code": "7410", "name": "Sähkö, vesi ja lämmitys"},
    {"code": "7750", "name": "IT-laitteet"},
    {"code": "8560", "name": "Puhelinkulut"},
]
START = "Valitse tili.\n\nTilikartta:\n"
LINES = "7410 Sähkö, vesi ja lämmitys\n7750 IT-laitteet\n8560 Puhelinkulut\n"
DUMP = {
    "charts": [{"name": "Liikekirjuri", "accounts": ACCOUNTS, "instructions": f"{START}{LINES}\n"}],
    "question": "Osto: Myyjä Oy",
}


class Reading(unittest.TestCase):
    def read(self, data):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "a.csv"
            path.write_bytes(data)
            return dict(m.read(path))

    def test_headings_and_encodings(self):
        text = "Kunta X\nToimittajan nimi;Y-tunnus;Tilin nimi\nVäre  Oy;1;Sähkö\nVäre Oy;1;Sähkö\n;1;Vesi\n"
        for encoding in ("utf-8-sig", "cp1252"):
            self.assertEqual(self.read(text.encode(encoding)), {("Väre Oy", "Sähkö"): 2})

    def test_the_name_is_read_instead_of_the_number(self):
        text = "Toimittaja;Toimittajan nimi;Tilin nimi\n77;Väre Oy;4349 Sähkö\n"
        self.assertEqual(self.read(text.encode()), {("Väre Oy", "Sähkö"): 1})

    def test_a_file_that_is_not_understood_is_refused(self):
        with self.assertRaises(ValueError):
            self.read("Toimittaja;Tilin nimi;Summa\nVäre Oy;;1\nVäre Oy;;1\nVäre Oy;Vesi;1\n;;0,00\n".encode())

    def test_sources_are_pinned_and_open(self):
        for s in m.sources("purchases") + m.sources("names"):
            self.assertIn(s["licence"], ("CC-BY-4.0", "CC0-1.0"))
            self.assertRegex(s["sha256"], "^[0-9a-f]{64}$")
            self.assertTrue(s["url"].startswith("https://"))
            self.assertEqual(Path(s["file"]).name, s["file"])


class Suppliers(unittest.TestCase):
    def setUp(self):
        self.concepts = g.load_concepts()
        for c in self.concepts:
            c["sellers"] = []
        self.people = g.People({"matti", "elisa"}, {"meikäläinen", "helen"})

    def find(self, purchases):
        found = g.suppliers(purchases, self.concepts, self.people, 2, 0.6)
        return {k: v["votes"] for k, v in found.items()}

    def test_names_of_people_are_left_out(self):
        for name in ("Matti Meikäläinen", "Tmi Koodi Oy", "Koodi Ky", "Yksityinen elinkeinonharjoittaja", "*** Oy"):
            self.assertFalse(g.is_company(name), name)
        for name in ("Taksi Matti Meikäläinen Oy", "MEIKÄLÄINEN MATTI OY", "Kuljetus M. Meikäläinen Oy",
                     "Meikäläinen M. Oy", "Meikäläinen M J Oy", "Matti J Meikäläinen Oy"):
            self.assertTrue(self.people.is_in(name), name)
        for name in ("Elisa Oyj", "Helen Oy", "K Meikäläinen-tuote Oy"):
            self.assertFalse(self.people.is_in(name), name)

    def test_each_publisher_has_one_vote(self):
        votes = self.find(
            {
                "A": [["Koodi Oy", "ICT-palvelut", 1000]],
                "B": [["KOODI OY", "Toimistotarvikkeet", 1]],
                "C": [["Yksin Oy", "ICT-palvelut", 5], ["Seka Oy", "ICT-palvelut", 1], ["Seka Oy", "Muut palvelut", 9]],
                "D": [["Seka Oy", "Muut palvelut", 9], ["Kylän Vesi Oy", "Vesi", 1], ["Kuvaamo Oy", "Vesi", 1]],
                "E": [["Etelän Työnvoima Oy", "Sähkö", 1]],
            }
        )
        self.assertEqual(votes, {"koodi": {"it": 0.5, "office": 0.5}, "kylän vesi": {"water": 1.0}})

    def test_concepts(self):
        for supplier, account, concept in [
            ("Elisa Oyj", "ICT-palvelut", "phone"),
            ("Koodi Oy", "ICT-palvelut", "it"),
            ("Remeo Oy", "Puhtaanapito- ja pesulapalvelut", "waste"),
            ("Puhdas Oy", "Puhtaanapito- ja pesulapalvelut", "cleaning"),
            ("Kaupungin Pesula Oy", "Puhtaanapito- ja pesulapalvelut", None),
            ("Scandic Hotels Oy", "Majoitus- ja ravitsemispalvelut", "travel"),
            ("Ravintola Oy", "Majoitus- ja ravitsemispalvelut", None),
            ("Koodi Oy", "Muut palvelut", None),
            ("Huolto Oy", "Kaluston rak. ja kunnossapitop", None),
            ("Tuoli Oy", "Kalusto, luetteloitava", None),
            ("Tuoli Oy", "Kalusto/ei luetteloitava", "equipment"),
            ("Tuoli Oy", "Kalusto seurattava", None),
            ("Tuoli Oy", "Kalusto (irtaimistorek) yli 800 €", None),
            ("Tuoli Oy", "Kalusto- ja välinevuokrat", None),
            ("Tuoli Oy", "Kalusto ei seurattava", "equipment"),
            ("Lomitus Oy", "Itsejärj. lomituksen korv.", None),
            ("Aine Oy", "Siivousaineet ja -välineet", None),
        ]:
            self.assertEqual(g.concept_of(self.concepts, supplier, account), concept, (supplier, account))

    def test_real_purchases_go_before_handwritten_sellers(self):
        self.concepts[0]["sellers"] = ["Kylän Vesi Oy", "Uusi Oy"]
        purchases = {p: [["Kylän Vesi Oy", "Muut palvelut", 1]] for p in "ABC"}
        self.assertEqual(self.find(purchases), {"uusi": {self.concepts[0]["name"]: 1.0}})

    def test_names_of_a_company_stay_in_one_split(self):
        self.assertEqual(g.split_of("fennia henki"), g.split_of("fennia"))


class Examples(unittest.TestCase):
    def test_a_varied_chart_has_the_answer(self):
        rng = random.Random(1)
        for _ in range(300):
            chart, code = g.varied_chart(rng, ACCOUNTS, "8560", {"8560": ["Puhelin"], "7410": ["Puhelin"]})
            names = {a["code"]: a["name"] for a in chart}
            self.assertEqual(len(names), len(chart))
            self.assertEqual(len(set(names.values())), len(chart))
            self.assertIn(names[code], ("Puhelin", "Puhelinkulut"))
            self.assertEqual(sorted(names), [a["code"] for a in chart])

    def test_a_full_concept_does_not_change_the_shares(self):
        concepts = g.load_concepts()
        accounts = [{"code": code, "name": code} for code in ("7750", "8600")]
        start = START + "7750 7750\n8600 8600\n\n"
        prompts = g.Prompts({**DUMP, "charts": [{"name": "Liikekirjuri", "accounts": accounts, "instructions": start}]})
        concepts = [{**c, "accounts": {"Liikekirjuri": c["accounts"].get("Liikekirjuri")}} for c in concepts]
        concepts = [c for c in concepts if c["name"] in ("it", "office")]
        votes = {"it": 0.75, "office": 0.25}
        found = {f"myyjä{i} x": {"name": f"Myyjä{i} Oy", "publishers": 3, "votes": votes} for i in range(100)}
        made = [e["concept"] for split, e in g.examples(random.Random(1), found, concepts, prompts, 6, 200, 300)]
        self.assertAlmostEqual(made.count("it") / len(made), 0.75, delta=0.08)

    def test_prompts_are_the_app_s(self):
        prompts = g.Prompts(DUMP)
        self.assertEqual(prompts.user(ACCOUNTS, "Väre Oy"), f"{START}{LINES}\nOsto: Väre Oy")
        changed = json.loads(json.dumps(DUMP))
        changed["charts"].append({**DUMP["charts"][0], "instructions": "Muuta"})
        with self.assertRaises(SystemExit):
            g.Prompts(changed)

    def test_formulas_are_neutralized(self):
        self.assertEqual(g.csv_text("=1+1"), "'=1+1")


if __name__ == "__main__":
    unittest.main()
