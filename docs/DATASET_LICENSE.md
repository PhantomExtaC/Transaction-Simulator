# Dataset License & Attribution Audit (D25)

## Reference Dataset
- **Name:** IBM Transactions for Anti Money Laundering (AML) — `HI-Small` split
- **Source:** https://www.kaggle.com/datasets/ealtman2019/ibm-transactions-for-anti-money-laundering-aml
- **Files Used Locally (`data/raw/`, gitignored):**
  - `HI-Small_Trans.csv`
  - `HI-Small_Patterns.txt` (typology calibration only, per D08)
- **License:** Community Data License Agreement — Sharing — Version 1.0 (**CDLA-Sharing-1.0**)
  - Reference: https://spdx.org/licenses/CDLA-Sharing-1.0.html

## Required Attribution
> Erik Altman, Jovan Blanuša, Luc von Niederhäusern, Béni Egressy, Andreea Anghel, and Kubilay Atasu.
> *"Realistic Synthetic Financial Transactions for Anti-Money Laundering Models."*
> NeurIPS 2023 Datasets and Benchmarks Track.

## Scientific Framing & Repository Compliance Rules
1. **Synthetic Reference:** IBM AMLworld is itself a synthetic multi-agent virtual-world dataset—not real banking data. All STYX validation claims are framed strictly as **statistical fidelity to the IBM reference distribution**, never as real-world financial data.
2. **No Raw Redistribution:** `data/raw/` and `data/processed/` are gitignored and never committed to this repository.
3. **Permitted Committed Artifacts:** Small, non-identifying aggregate summaries (such as `python/analysis/out/raw_sanity.json` and statistical profiles) contain zero raw transactions or source account identifiers.