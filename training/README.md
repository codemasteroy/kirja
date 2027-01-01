# Training data for account suggestions

Draft for stage 6 of [#290](https://github.com/codemasteroy/kirja/issues/290). It makes examples for
fine-tuning the model that suggests the expense account of a purchase, and trains it in Vertex AI.

The examples come from the purchase invoices that Finnish municipalities publish as open data. They tell
the seller and the account a bookkeeper chose. **Real kirja ledgers are never used here.** They are only for
measuring, see [`model-helper/README.md`](../model-helper/README.md).

## Making the examples

```bash
python3 -m venv training/venv && training/venv/bin/pip install -r training/requirements.txt
mkdir -p training/data
cargo run -p kirja-suggest --example charts > training/data/charts.json
training/venv/bin/python training/generate.py
```

It downloads about 2.4 GB to `training/data`, which is not committed. The same seed gives the same examples.

| File in `data/examples` | |
|---|---|
| `train.jsonl`, `validation.jsonl`, `test.jsonl` | Chat messages with the prompt of the app. A seller is only in one of them |
| `review.csv` | A sample of sellers for an accountant to check |

To see how a model does with the test examples, with the program the app uses:

```bash
training/venv/bin/python training/score.py target/release/kirja-model MODEL.gguf
```

With 99 sellers of the test examples, each once:

| | Model of kirja 0.29 (Gemma 4 E2B, not fine-tuned) | [Fine-tuned model](https://huggingface.co/kirjanpito/kirja-gemma-4-E2B-GGUF) |
|---|---|---|
| Right account | 41 of 99 | 80 of 99 |
| Shown (confidence at least 90 %) | 14, of which 11 right | 51, of which 51 right |

The tests need no downloads: `cd training && python3 -m unittest test_training.py`

## Training

```bash
GPU=a100 training/vertex.sh PROJECT NAME
```

It runs `train.py` in Google's Vertex AI, on one GPU in the Netherlands, and **costs money**: an NVIDIA A100
about 4.40 dollars an hour. The first model took 40 minutes, so about 3 dollars. Without `GPU=a100` it is an
L4, about 1 to 1.60 dollars an hour. It is slower, and two jobs on it never started. Each
needs a quota from Google. The job is stopped after 4 hours, or `HOURS`. The result is a file for `kirja-model`, quantized
the same way as the model kirja uses now. The base is Google's unquantized version of that model (Apache 2.0).

### The small model

`train_small.py` fine-tunes FunctionGemma 270M or Gemma 3 270M with the same examples. This trains one of
them in three ways on one GPU, and keeps three versions of each:

```bash
GPU=a100 JOB=job_versions.sh training/vertex.sh PROJECT NAME functiongemma
```

The one kirja uses is from the first run (LoRA, the lowest validation loss). Runs differ: later versions
chose the right account about as often, but were more often sure of a wrong one. Compare them with
`score.py --examples data/examples/validation.jsonl`, and use the test examples only for the chosen one.

With 99 sellers of the test examples:

| | Large (Gemma 4 E2B) | Small (FunctionGemma 270M) | Not used (Gemma 3 270M) |
|---|---|---|---|
| Right account | 80 | 68 | 75 |
| Confidence at least 90 % | 51, all right | 41, 39 right | 63, 55 right |
| Confidence at least 95 % | 42, all right | 30, all right | 55, 49 right |

The validation loss was the lowest in the middle of the first training, after one of two epochs, and the
adapter from there was kept. Longer training with the same examples won't help.

## How it works

1. `municipal.py` downloads the files in `sources.json`, checks their SHA-256 and reads the sellers and
   the names of the accounts.
2. `concepts.json` tells which of kirja's accounts a municipal account means, such as *Lämmitys* → 7410 in
   Liikekirjuri and 4200 in AsuntoOy. **This is the file for an accountant to check.** Accounts without a
   clear match, such as *Muut palvelut*, are left out.
3. Each publisher has one vote for a seller. If they book it in different ways, the examples do too, so
   that the model learns to be less sure of it.
4. `generate.py` writes the seller as on bank statements and receipts. Half of the examples have a chart
   with other numbers and names, so that the model reads the chart and doesn't learn numbers by heart.

`sellers` in `concepts.json` are written by hand: companies that small businesses buy from and
municipalities seldom do. They are used only if fewer than three
publishers have bought from them, and never in the test. The housing companies among them are invented.

## Licences and personal data

- All files are CC BY 4.0 or CC0 in the portal. Files without a licence, or with a share-alike or
  non-commercial one, are not used. A published model or data set must credit the publishers in
  `sources.json` and say that the data was changed.
- The licences don't cover personal data. Only companies and associations are used. Sole traders, Ky and Ay
  are left out, and so are companies whose name has the full name of a person, or a surname and
  initials, found with the open name statistics of the Digital and Population Data Services Agency.
  Companies with only a surname, such as *Rantalainen Oy*, are kept.
- The downloaded files have more than that. Don't share them or commit them.

## Known limits

- The test has few sellers, so its result changes by several points when they are drawn again: only those that at least three publishers have bought from, or a local utility
  whose name tells what it sells.
- Municipalities don't buy like small companies. Good results here don't prove good results with a real
  ledger.
- There are no examples for fuel, training, health care, wages, taxes or purchases from abroad, because
  the right account isn't clear from the municipal one.
- The words after the seller's name, such as *sähkönsiirto*, are invented.
