#!/usr/bin/env python3
"""Independent raw-CSV sanity check for IBM AML HI-Small (P3.3 / D21).

Recomputes row counts, laundering prevalence, timestamp bounds/resolution,
unique accounts & banks, self-transfer/same-bank rates, per-column null counts,
categorical vocabularies, and exact per-currency decimal precision directly
from the raw CSV without silent float coercion.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import sys
from pathlib import Path
from typing import Any

import polars as pl


def sha256_file(path: Path, chunk_size: int = 1024 * 1024) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(chunk_size):
            h.update(chunk)
    return h.hexdigest()


def read_raw_headers(path: Path) -> list[str]:
    with path.open("r", encoding="utf-8", newline="") as f:
        reader = csv.reader(f)
        try:
            return [col.strip() for col in next(reader)]
        except StopIteration as exc:
            raise ValueError(f"CSV file is empty: {path}") from exc


def collect_streaming(lf: pl.LazyFrame) -> pl.DataFrame:
    try:
        return lf.collect(engine="streaming")
    except TypeError:
        return lf.collect()


def build_positional_names(raw_headers: list[str]) -> list[str]:
    """Assign unique positional aliases so duplicate headers ('Account') stay unambiguous."""
    seen: dict[str, int] = {}
    aliases: list[str] = []
    for name in raw_headers:
        count = seen.get(name, 0)
        seen[name] = count + 1
        aliases.append(name if count == 0 else f"{name}__{count}")
    return aliases


def analyze_currency_leg(
    lf: pl.LazyFrame,
    amount_col: str,
    currency_col: str,
) -> dict[str, dict[str, Any]]:
    """Audit exact string decimal places, negatives, zeros, and numeric min/max per currency."""
    trimmed = pl.col(amount_col).str.strip_chars()
    curr = pl.col(currency_col).str.strip_chars()
    frac_part = (
        pl.when(trimmed.str.contains(r"\."))
        .then(trimmed.str.split_exact(".", 1).struct.field("field_1"))
        .otherwise(pl.lit(""))
    )
    as_f64 = trimmed.cast(pl.Float64, strict=False)

    df = collect_streaming(
        lf.select(
            curr.alias("currency"),
            trimmed.alias("raw_amt"),
            frac_part.str.len_bytes().alias("dec_places"),
            as_f64.alias("amt_num"),
        )
        .group_by("currency")
        .agg(
            pl.len().alias("count"),
            pl.col("amt_num").min().alias("min"),
            pl.col("amt_num").max().alias("max"),
            (pl.col("amt_num") < 0).sum().alias("negative_count"),
            (pl.col("amt_num") == 0).sum().alias("zero_count"),
            pl.col("amt_num").is_null().sum().alias("unparseable_count"),
            pl.col("dec_places").max().alias("max_observed_decimal_places"),
        )
        .sort("currency")
    )

    out: dict[str, dict[str, Any]] = {}
    for row in df.iter_rows(named=True):
        key = row["currency"] if row["currency"] is not None else "<NULL>"
        out[key] = {
            "count": int(row["count"]),
            "min": row["min"],
            "max": row["max"],
            "negative_count": int(row["negative_count"]),
            "zero_count": int(row["zero_count"]),
            "unparseable_count": int(row["unparseable_count"]),
            "max_observed_decimal_places": int(row["max_observed_decimal_places"]),
        }
    return out


def compute_raw_sanity(csv_path: Path, timestamp_format: str) -> dict[str, Any]:
    raw_headers = read_raw_headers(csv_path)
    if len(raw_headers) < 11:
        raise ValueError(f"Expected >= 11 columns, found {len(raw_headers)}: {raw_headers}")

    aliases = build_positional_names(raw_headers)
    # Positional IBM layout (confirmed against raw_headers):
    # 0: Timestamp, 1: From Bank, 2: Account (src), 3: To Bank, 4: Account (dst),
    # 5: Amount Received, 6: Receiving Currency, 7: Amount Paid, 8: Payment Currency,
    # 9: Payment Format, 10: Is Laundering
    c_ts = aliases[0]
    c_from_bank = aliases[1]
    c_src_acc = aliases[2]
    c_to_bank = aliases[3]
    c_dst_acc = aliases[4]
    c_amt_recv = aliases[5]
    c_curr_recv = aliases[6]
    c_amt_paid = aliases[7]
    c_curr_paid = aliases[8]
    c_fmt = aliases[9]
    c_lbl = aliases[10]

    # Force all columns to Utf8 (infer_schema_length=0) to prevent silent coercions
    lf = pl.scan_csv(
        csv_path,
        has_header=True,
        new_columns=aliases,
        infer_schema_length=0,
        null_values=[],
    )

    # 1. Core counts, nulls, laundering, self-transfers, same-bank, timestamps
    ts_parsed = pl.col(c_ts).str.strip_chars().str.to_datetime(
        format=timestamp_format, strict=False
    )
    lbl_trimmed = pl.col(c_lbl).str.strip_chars()

    null_exprs = [
        (pl.col(alias).is_null() | (pl.col(alias).str.strip_chars() == ""))
        .sum()
        .alias(f"null__{idx}")
        for idx, alias in enumerate(aliases)
    ]

    summary_df = collect_streaming(
        lf.select(
            pl.len().alias("row_count"),
            (lbl_trimmed == "1").sum().alias("laundering_count"),
            (
                pl.col(c_src_acc).str.strip_chars()
                == pl.col(c_dst_acc).str.strip_chars()
            )
            .sum()
            .alias("self_transfer_count"),
            (
                pl.col(c_from_bank).str.strip_chars()
                == pl.col(c_to_bank).str.strip_chars()
            )
            .sum()
            .alias("same_bank_count"),
            ts_parsed.min().alias("ts_min"),
            ts_parsed.max().alias("ts_max"),
            ts_parsed.is_null().sum().alias("ts_unparseable"),
            (ts_parsed.dt.second() != 0).sum().alias("ts_non_zero_seconds"),
            pl.col(c_src_acc).str.strip_chars().n_unique().alias("unique_src_accounts"),
            pl.col(c_dst_acc).str.strip_chars().n_unique().alias("unique_dst_accounts"),
            pl.col(c_from_bank).str.strip_chars().n_unique().alias("unique_from_banks"),
            pl.col(c_to_bank).str.strip_chars().n_unique().alias("unique_to_banks"),
            *null_exprs,
        )
    )
    row = summary_df.row(0, named=True)
    row_count = int(row["row_count"])
    laundering_count = int(row["laundering_count"])
    self_transfer_count = int(row["self_transfer_count"])
    same_bank_count = int(row["same_bank_count"])

    # 2. Combined unique accounts & banks (union across source and destination columns)
    unique_accounts_combined = int(
        collect_streaming(
            pl.concat(
                [
                    lf.select(pl.col(c_src_acc).str.strip_chars().alias("acc")),
                    lf.select(pl.col(c_dst_acc).str.strip_chars().alias("acc")),
                ]
            ).select(pl.col("acc").n_unique())
        ).item()
    )

    unique_banks_combined = int(
        collect_streaming(
            pl.concat(
                [
                    lf.select(pl.col(c_from_bank).str.strip_chars().alias("bank")),
                    lf.select(pl.col(c_to_bank).str.strip_chars().alias("bank")),
                ]
            ).select(pl.col("bank").n_unique())
        ).item()
    )

    # 3. Categorical distinct value counts
    categoricals: dict[str, dict[str, int]] = {}
    for label_name, alias in [
        ("Receiving Currency", c_curr_recv),
        ("Payment Currency", c_curr_paid),
        ("Payment Format", c_fmt),
        ("Is Laundering", c_lbl),
    ]:
        cat_df = collect_streaming(
            lf.select(pl.col(alias).str.strip_chars().alias("val"))
            .group_by("val")
            .len()
            .sort("val")
        )
        categoricals[label_name] = {
            (r["val"] if r["val"] is not None else "<NULL>"): int(r["len"])
            for r in cat_df.iter_rows(named=True)
        }

    # 4. Per-currency amount min/max & decimal-place audit
    recv_stats = analyze_currency_leg(lf, c_amt_recv, c_curr_recv)
    paid_stats = analyze_currency_leg(lf, c_amt_paid, c_curr_paid)

    per_col_nulls = {
        f"[{idx}] {raw_headers[idx]}": int(row[f"null__{idx}"])
        for idx in range(len(raw_headers))
    }

    ts_min = row["ts_min"]
    ts_max = row["ts_max"]

    return {
        "raw_file_path": str(csv_path),
        "raw_file_sha256": sha256_file(csv_path),
        "raw_headers": raw_headers,
        "row_count": row_count,
        "laundering": {
            "count": laundering_count,
            "rate": (laundering_count / row_count) if row_count > 0 else 0.0,
            "distinct_raw_values": categoricals["Is Laundering"],
        },
        "timestamp": {
            "format_used": timestamp_format,
            "min_utc": ts_min.isoformat() if ts_min is not None else None,
            "max_utc": ts_max.isoformat() if ts_max is not None else None,
            "min_epoch_secs": int(ts_min.timestamp()) if ts_min is not None else None,
            "max_epoch_secs": int(ts_max.timestamp()) if ts_max is not None else None,
            "non_zero_seconds_count": int(row["ts_non_zero_seconds"]),
            "unparseable_count": int(row["ts_unparseable"]),
        },
        "entities": {
            "unique_accounts_combined": unique_accounts_combined,
            "unique_source_accounts": int(row["unique_src_accounts"]),
            "unique_dest_accounts": int(row["unique_dst_accounts"]),
            "unique_banks_combined": unique_banks_combined,
            "unique_from_banks": int(row["unique_from_banks"]),
            "unique_to_banks": int(row["unique_to_banks"]),
        },
        "transfers": {
            "self_transfer_count": self_transfer_count,
            "self_transfer_rate": (self_transfer_count / row_count) if row_count > 0 else 0.0,
            "same_bank_count": same_bank_count,
            "same_bank_rate": (same_bank_count / row_count) if row_count > 0 else 0.0,
        },
        "per_column_null_counts": per_col_nulls,
        "categorical_distinct_values": categoricals,
        "per_currency_amounts": {
            "amount_received": recv_stats,
            "amount_paid": paid_stats,
        },
    }


def compare_with_rust(sanity: dict[str, Any], rust_meta_path: Path) -> bool:
    meta = json.loads(rust_meta_path.read_text(encoding="utf-8"))
    ok = True

    checks = [
        ("raw_file_sha256", sanity["raw_file_sha256"], meta["raw_file_sha256"]),
        ("raw_data_rows", sanity["row_count"], meta["raw_data_rows"]),
    ]
    if meta["rejected_rows"] == 0 and meta["dropped_rows"] == 0:
        checks.extend(
            [
                ("unique_banks", sanity["entities"]["unique_banks_combined"], meta["unique_banks"]),
                (
                    "unique_accounts",
                    sanity["entities"]["unique_accounts_combined"],
                    meta["unique_accounts"],
                ),
            ]
        )

    print("\n=== Python vs Rust (styx-data) Reconciliation ===")
    for name, py_val, rs_val in checks:
        match = py_val == rs_val
        status = "PASS" if match else "FAIL"
        print(f"  [{status}] {name}: python={py_val} | rust={rs_val}")
        if not match:
            ok = False

    reconciled = (
        meta["accepted_rows"] + meta["rejected_rows"] + meta["dropped_rows"]
        == meta["raw_data_rows"]
    )
    status = "PASS" if reconciled else "FAIL"
    print(
        f"  [{status}] row_reconciliation: accepted({meta['accepted_rows']}) + "
        f"rejected({meta['rejected_rows']}) + dropped({meta['dropped_rows']}) == "
        f"raw({meta['raw_data_rows']})"
    )
    if not reconciled:
        ok = False

    return ok


def main() -> int:
    parser = argparse.ArgumentParser(description="Independent raw CSV sanity check (P3.3)")
    parser.add_argument(
        "--input",
        type=Path,
        default=Path("data/raw/HI-Small_Trans.csv"),
        help="Path to raw CSV file",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=Path("python/analysis/out/raw_sanity.json"),
        help="Output JSON path",
    )
    parser.add_argument(
        "--timestamp-format",
        default="%Y/%m/%d %H:%M",
        help="Timestamp format string (default: IBM %%Y/%%m/%%d %%H:%%M)",
    )
    parser.add_argument(
        "--compare-rust",
        type=Path,
        default=None,
        help="Optional path to data/processed/dataset_meta.json for Gate 3 parity check",
    )
    args = parser.parse_args()

    if not args.input.exists():
        print(f"ERROR: input CSV not found: {args.input}", file=sys.stderr)
        return 1

    sanity = compute_raw_sanity(args.input, args.timestamp_format)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(sanity, indent=2, sort_keys=True) + "\n", encoding="utf-8")

    print(f"Wrote sanity report -> {args.output}")
    print(f"  rows={sanity['row_count']:,} | laundering={sanity['laundering']['count']:,} "
          f"({sanity['laundering']['rate']:.4%})")
    print(f"  time=[{sanity['timestamp']['min_utc']} .. {sanity['timestamp']['max_utc']}] "
          f"| unparseable={sanity['timestamp']['unparseable_count']}")
    print(f"  unique_accounts={sanity['entities']['unique_accounts_combined']:,} | "
          f"unique_banks={sanity['entities']['unique_banks_combined']:,}")
    print(f"  self_transfers={sanity['transfers']['self_transfer_count']:,} "
          f"({sanity['transfers']['self_transfer_rate']:.4%})")

    # Highlight any currency whose observed decimal precision exceeds 2 (or 8 for BTC)
    print("  max observed decimal places (Amount Received):")
    for curr, stats in sanity["per_currency_amounts"]["amount_received"].items():
        print(f"    {curr:18s}: max_dec={stats['max_observed_decimal_places']} "
              f"min={stats['min']} max={stats['max']} neg={stats['negative_count']}")

    if args.compare_rust is not None:
        if not args.compare_rust.exists():
            print(f"ERROR: Rust meta file not found: {args.compare_rust}", file=sys.stderr)
            return 1
        if not compare_with_rust(sanity, args.compare_rust):
            return 2

    return 0


if __name__ == "__main__":
    raise SystemExit(main())