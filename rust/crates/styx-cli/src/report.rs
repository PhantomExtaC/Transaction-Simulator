//! Renders a human-readable Markdown profile summary (`PROFILE_REPORT.md`) from
//! `normal/profile.json` and `laundering/laundering_profile.json` (`P4.4`).

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use styx_data::profile::model::{LaunderingProfile, NormalProfile};

/// Loads `normal/profile.json` and `laundering/laundering_profile.json` from `profile_dir`
/// and writes a formatted Markdown report to `out_path`.
pub fn generate_profile_report(
    profile_dir: &Path,
    out_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let normal_json = fs::read_to_string(profile_dir.join("normal/profile.json"))?;
    let laundering_json =
        fs::read_to_string(profile_dir.join("laundering/laundering_profile.json"))?;

    let normal: NormalProfile = serde_json::from_str(&normal_json)?;
    let laundering: LaunderingProfile = serde_json::from_str(&laundering_json)?;

    let markdown = render_markdown_report(&normal, &laundering);
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(out_path, markdown)?;
    Ok(())
}

/// Renders deterministic Markdown summarizing all sections of [`NormalProfile`] and [`LaunderingProfile`].
#[must_use]
pub fn render_markdown_report(normal: &NormalProfile, laundering: &LaunderingProfile) -> String {
    let mut out = String::new();
    let h = &normal.header;

    let _ = writeln!(
        out,
        "# STYX PROTOCOL — Statistical Profile Report: `{}`\n",
        h.dataset_name
    );

    // 1. Provenance & Integrity
    let _ = writeln!(out, "## 1. Provenance & Artifact Integrity\n");
    let _ = writeln!(out, "| Metric | Value |");
    let _ = writeln!(out, "|---|---|");
    let _ = writeln!(
        out,
        "| Schema / Profiler Version | `{}` / `{}` (`{}`) |",
        h.profile_schema_version, h.profiler_version, h.git_commit
    );
    let _ = writeln!(out, "| Raw CSV SHA-256 | `{}` |", h.raw_file_sha256);
    let _ = writeln!(
        out,
        "| Normal `profile_content_hash` | `{}` |",
        h.profile_content_hash
    );
    let _ = writeln!(
        out,
        "| Laundering `profile_content_hash` | `{}` |",
        laundering.header.profile_content_hash
    );
    let _ = writeln!(
        out,
        "| Normal Rows (`is_fraud == false`) | `{}` |",
        h.normal_row_count
    );
    let _ = writeln!(
        out,
        "| Laundering Rows (`is_fraud == true`) | `{}` (`{:.4}%`) |",
        h.laundering_row_count,
        laundering.prevalence_rate * 100.0
    );
    let _ = writeln!(out, "| Time Resolution | `{}` |\n", h.time_resolution);

    let _ = writeln!(out, "### Parquet Sidecar SHA-256 Manifest\n");
    let _ = writeln!(out, "| Sidecar File | SHA-256 |");
    let _ = writeln!(out, "|---|---|");
    for (name, sha) in &h.sidecar_hashes {
        let _ = writeln!(out, "| `{name}` | `{sha}` |");
    }
    let _ = writeln!(out);

    // 2. Numeric Amount Distributions (Top Strata by Count)
    let _ = writeln!(
        out,
        "## 2. Numeric Amount Distributions (`amount_sent`, Normal Population)\n"
    );
    let mut strata: Vec<(&String, &styx_data::profile::numeric::NumericStratumStats)> = normal
        .numeric
        .amount_sent
        .by_currency_format
        .iter()
        .collect();
    strata.sort_by(|a, b| {
        b.1.total_count
            .cmp(&a.1.total_count)
            .then_with(|| a.0.cmp(b.0))
    });

    let _ = writeln!(
        out,
        "| Stratum (`Currency\\|Format`) | Total | Zero Rate | Log Mean | Log Std | Log Skew | Log Kurt | p50 (log) | p99 (log) | Hill $\\hat{{\\alpha}}_k$ | Whole-Unit % |"
    );
    let _ = writeln!(
        out,
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
    );
    for (name, s) in strata.iter().take(12) {
        let p50 = s.log_quantiles.as_ref().map(|q| q.p50);
        let p99 = s.log_quantiles.as_ref().map(|q| q.p99);
        let hill_a = s.hill.as_ref().and_then(|hill| hill.hill_alpha);
        let _ = writeln!(
            out,
            "| `{name}` | {} | {:.3}% | {} | {} | {} | {} | {} | {} | {} | {:.2}% |",
            s.total_count,
            s.zero_rate * 100.0,
            fmt_opt(s.log_mean),
            fmt_opt(s.log_std),
            fmt_opt(s.log_skew),
            fmt_opt(s.log_kurtosis),
            fmt_opt(p50),
            fmt_opt(p99),
            fmt_opt(hill_a),
            s.rounding.frac_whole_unit * 100.0
        );
    }
    let _ = writeln!(
        out,
        "\n> **Tail Caveat:** Hill $\\hat{{\\alpha}}_k$ is computed over the top $k = \\max(20, \\lfloor 0.01n \\rfloor)$ order statistics and serves strictly as a comparative heavy-tail diagnostic.\n"
    );

    // 3. Two-Leg Currency & FX Behaviour
    let fx = &normal.numeric.fx;
    let _ = writeln!(out, "## 3. Two-Leg Currency & FX Diagnostics\n");
    let _ = writeln!(
        out,
        "- **Same-Currency Rate:** `{:.4}%` ({} / {} rows)",
        fx.same_currency_rate * 100.0,
        fx.same_currency_count,
        h.normal_row_count
    );
    let _ = writeln!(
        out,
        "- **Same-Currency Exact Minor-Unit Match Rate:** `{}` ({} rows)\n",
        fx.same_currency_exact_match_rate
            .map_or_else(|| "N/A".to_string(), |r| format!("{:.4}%", r * 100.0)),
        fx.same_currency_exact_match_count
    );

    // 4. Categorical Marginals & Bank Concentration
    let cat = &normal.categorical;
    let _ = writeln!(out, "## 4. Categorical Marginals & Bank Concentration\n");
    let _ = writeln!(out, "### Payment Format Marginal\n");
    let _ = writeln!(out, "| Payment Format | Count | Share |");
    let _ = writeln!(out, "|---|---:|---:|");
    let mut fmts: Vec<_> = cat.payment_format.frequencies.iter().collect();
    fmts.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(b.0)));
    for (name, entry) in fmts {
        let _ = writeln!(
            out,
            "| `{name}` | {} | {:.3}% |",
            entry.count,
            entry.probability * 100.0
        );
    }
    let _ = writeln!(out);

    let _ = writeln!(out, "### Currency Sent Marginal (Top 10)\n");
    let _ = writeln!(out, "| Currency | Count | Share |");
    let _ = writeln!(out, "|---|---:|---:|");
    let mut currs: Vec<_> = cat.currency_sent.frequencies.iter().collect();
    currs.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(b.0)));
    for (name, entry) in currs.iter().take(10) {
        let _ = writeln!(
            out,
            "| `{name}` | {} | {:.3}% |",
            entry.count,
            entry.probability * 100.0
        );
    }
    let _ = writeln!(out);

    let bt = &cat.bank_transitions;
    let _ = writeln!(out, "### Bank Concentration & Transitions\n");
    let _ = writeln!(
        out,
        "- **Unique Source / Destination Banks:** `{}` / `{}`",
        bt.unique_source_banks, bt.unique_dest_banks
    );
    let _ = writeln!(
        out,
        "- **Unique Directed Bank Pairs:** `{}`",
        bt.unique_directed_pairs
    );
    let _ = writeln!(
        out,
        "- **Same-Bank Transfer Rate:** `{:.4}%` ({} rows)",
        bt.same_bank_rate * 100.0,
        bt.same_bank_count
    );
    if let Some(q) = &bt.per_bank_same_bank_rate_quantiles {
        let _ = writeln!(
            out,
            "- **Per-Bank Same-Bank Rate Quantiles:** p10=`{:.4}`, p50=`{:.4}`, p90=`{:.4}`, p99=`{:.4}`\n",
            q.p10, q.p50, q.p90, q.p99
        );
    }

    // 5. Temporal Dynamics
    let tmp = &normal.temporal;
    let _ = writeln!(out, "## 5. Temporal Dynamics & Burstiness\n");
    let _ = writeln!(
        out,
        "- **Epoch Range (UTC seconds):** `{:?}` .. `{:?}` (span: `{:?}` s across `{}` days / `{}` hours)",
        tmp.min_epoch_secs,
        tmp.max_epoch_secs,
        tmp.total_span_secs,
        tmp.day_buckets,
        tmp.hour_buckets
    );
    let _ = writeln!(
        out,
        "- **Global Inter-Arrival:** mean=`{}` s, std=`{}` s, zero-dt rate=`{:.3}%`, burstiness $B$=`{}`",
        fmt_opt(tmp.global_inter_arrival.mean_secs),
        fmt_opt(tmp.global_inter_arrival.std_secs),
        tmp.global_inter_arrival.zero_dt_rate * 100.0,
        fmt_opt(tmp.global_inter_arrival.burstiness)
    );
    if let Some(q) = &tmp.active_span.quantiles_secs {
        let _ = writeln!(
            out,
            "- **Per-Account Active Span:** zero-span rate=`{:.3}%`, p50=`{:.0}` s, p90=`{:.0}` s, max=`{:.0}` s\n",
            tmp.active_span.zero_span_rate * 100.0,
            q.p50,
            q.p90,
            q.p100
        );
    }

    let _ = writeln!(
        out,
        "### Per-Activity-Class Sender Inter-Arrival & Burstiness\n"
    );
    let _ = writeln!(
        out,
        "| Activity Class | Intervals | Mean (s) | Median (s) | p90 (s) | Burstiness $B$ |"
    );
    let _ = writeln!(out, "|---:|---:|---:|---:|---:|---:|");
    for (class_id, ia) in &tmp.per_activity_class_inter_arrival {
        let med = ia.quantiles_secs.as_ref().map(|q| q.p50);
        let p90 = ia.quantiles_secs.as_ref().map(|q| q.p90);
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} |",
            class_id,
            ia.count,
            fmt_opt(ia.mean_secs),
            fmt_opt(med),
            fmt_opt(p90),
            fmt_opt(ia.burstiness)
        );
    }
    let _ = writeln!(out);

    // 6. Account Activity Classes & Companion Enrichment
    let acc = &normal.account;
    let _ = writeln!(out, "## 6. Account Population & Activity Classes\n");
    let _ = writeln!(
        out,
        "- **Active Normal Accounts:** `{}` (multi-bank: `{}` = `{:.4}%`)",
        acc.active_account_count,
        acc.multi_bank_account_count,
        acc.multi_bank_account_rate * 100.0
    );
    let _ = writeln!(
        out,
        "- **Activity-Class Cutpoints (`total_tx_count`):** `{:?}`\n",
        acc.activity_class_cutpoints
    );
    let _ = writeln!(
        out,
        "| Class | Tx Count Range | Accounts | Account Share | Tx Participations | Tx Share |"
    );
    let _ = writeln!(out, "|---:|---|---:|---:|---:|---:|");
    for c in &acc.activity_classes {
        let _ = writeln!(
            out,
            "| {} | `{}..={}` | {} | {:.2}% | {} | {:.2}% |",
            c.class_id,
            c.min_count,
            c.max_count,
            c.account_count,
            c.account_share * 100.0,
            c.tx_count_sum,
            c.tx_share * 100.0
        );
    }
    let _ = writeln!(out);

    if let Some(comp) = &normal.companion_accounts {
        let _ = writeln!(
            out,
            "### Companion Accounts Enrichment (`HI-Small_accounts.csv`)\n"
        );
        let _ = writeln!(
            out,
            "- **Registered Accounts:** `{}` | **Dormant Estimate (`0` txs):** `{}` | **Unique Entities:** `{}`\n",
            comp.total_registered_accounts,
            comp.dormant_account_estimate,
            comp.unique_entities_in_file
        );
        let _ = writeln!(out, "| Entity Type | Count | Share |");
        let _ = writeln!(out, "|---|---:|---:|");
        let mut etypes: Vec<_> = comp.entity_type_distribution.frequencies.iter().collect();
        etypes.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(b.0)));
        for (etype, entry) in etypes {
            let _ = writeln!(
                out,
                "| `{etype}` | {} | {:.2}% |",
                entry.count,
                entry.probability * 100.0
            );
        }
        let _ = writeln!(out);
    }

    // 7. Graph & Relational Structure
    let rel = &normal.relational;
    let _ = writeln!(out, "## 7. Graph & Relational Structure\n");
    let _ = writeln!(out, "| Graph Metric | Value |");
    let _ = writeln!(out, "|---|---|");
    let _ = writeln!(
        out,
        "| Nodes (`|V|`) / Multiset Edges (`|E|`) | `{}` / `{}` |",
        rel.node_count, rel.edge_multiset_count
    );
    let _ = writeln!(
        out,
        "| Unique Directed Pairs (`|E_unique|`) | `{}` |",
        rel.unique_directed_pairs
    );
    let _ = writeln!(
        out,
        "| Repeated-Counterparty Rate | `{:.4}%` |",
        rel.repeated_counterparty_rate * 100.0
    );
    let _ = writeln!(
        out,
        "| Self-Loop Rate | `{:.4}%` (`{}` txs) |",
        rel.self_loop_rate * 100.0,
        rel.self_loop_count
    );
    let _ = writeln!(
        out,
        "| Edge Reciprocity | `{}` |",
        fmt_opt_pct(rel.edge_reciprocity)
    );
    let _ = writeln!(
        out,
        "| Volume Reciprocity | `{}` |",
        fmt_opt_pct(rel.volume_reciprocity)
    );
    let _ = writeln!(
        out,
        "| Weakly Connected Components (WCC) | `{}` (giant component: `{}` nodes = `{:.2}%`) |\n",
        rel.wcc_count,
        rel.giant_component_size,
        rel.giant_component_fraction * 100.0
    );

    // 8. Isolated Laundering & Patterns Calibration (D08)
    let _ = writeln!(out, "## 8. Isolated Laundering Calibration Summary (D08)\n");
    let _ = writeln!(
        out,
        "- **Unique Laundering Accounts:** `{}`",
        laundering.unique_laundering_accounts
    );
    let _ = writeln!(
        out,
        "- **Laundering Self-Loop Rate:** `{:.4}%`",
        laundering.laundering_self_loop_rate * 100.0
    );
    let _ = writeln!(
        out,
        "- **Laundering Same-Bank Rate:** `{:.4}%`\n",
        laundering.laundering_same_bank_rate * 100.0
    );

    if let Some(pat) = &laundering.patterns {
        let _ = writeln!(
            out,
            "- **Patterns File:** `{}` attempts covering `{}` pattern rows (`diff_vs_labels = {}`)\n",
            pat.total_attempts, pat.total_pattern_tx_rows, pat.laundering_row_diff
        );
        let _ = writeln!(
            out,
            "| Typology Family | Attempts | Share | Tx/Attempt (med / max) | Accounts/Attempt (med / max) | Duration s (med / p90) |"
        );
        let _ = writeln!(out, "|---|---:|---:|---:|---:|---:|");
        for (typ_name, stats) in &pat.by_typology {
            let dur_str = stats.duration_secs.as_ref().map_or_else(
                || "N/A".to_string(),
                |d| format!("{:.0} / {:.0}", d.median, d.p90),
            );
            let _ = writeln!(
                out,
                "| `{typ_name}` | {} | {:.2}% | {:.1} / {:.0} | {:.1} / {:.0} | {} |",
                stats.attempt_count,
                stats.attempt_share * 100.0,
                stats.tx_per_attempt.median,
                stats.tx_per_attempt.max,
                stats.unique_accounts_per_attempt.median,
                stats.unique_accounts_per_attempt.max,
                dur_str
            );
        }
        let _ = writeln!(out);
    }

    out
}

fn fmt_opt(v: Option<f64>) -> String {
    v.map_or_else(|| "null".to_string(), |x| format!("{x:.4}"))
}

fn fmt_opt_pct(v: Option<f64>) -> String {
    v.map_or_else(|| "null".to_string(), |x| format!("{:.4}%", x * 100.0))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use styx_data::config::AdapterConfig;
    use styx_data::engine::convert_csv;
    use styx_data::profile::config::ProfileConfig;
    use styx_data::profile::engine::run_full_profiler;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn generates_complete_markdown_report_from_profile_artifacts() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let adapter_cfg =
            AdapterConfig::from_path(&root.join("configs/adapters/ibm_aml_hi_small.toml")).unwrap();
        let mut profile_cfg = ProfileConfig::from_path(&root.join("configs/profile.toml")).unwrap();
        profile_cfg.min_stratum_size = 1;

        let tmp = TempDir::new().unwrap();
        let raw_csv = tmp.path().join("sample.csv");
        fs::write(
            &raw_csv,
            "\
Timestamp,From Bank,Account,To Bank,Account,Amount Received,Receiving Currency,Amount Paid,Payment Currency,Payment Format,Is Laundering
2022/09/01 00:00,B1,A1,B1,A2,100.00,US Dollar,100.00,US Dollar,ACH,0
2022/09/01 00:10,B2,A2,B1,A1,50.00,US Dollar,50.00,US Dollar,Wire,0
2022/09/01 00:20,B1,A1,B2,A2,900.00,US Dollar,900.00,US Dollar,ACH,1
",
        )
        .unwrap();

        let processed = tmp.path().join("processed");
        let prof_dir = tmp.path().join("profile");
        let report_path = tmp.path().join("output/PROFILE_REPORT.md");

        convert_csv(&raw_csv, &adapter_cfg, &processed, 16).unwrap();
        run_full_profiler(&processed, None, &adapter_cfg, &profile_cfg, &prof_dir).unwrap();
        generate_profile_report(&prof_dir, &report_path).unwrap();

        let md = fs::read_to_string(&report_path).unwrap();
        assert!(md.contains("# STYX PROTOCOL — Statistical Profile Report: `ibm_aml_hi_small`"));
        assert!(md.contains("## 1. Provenance & Artifact Integrity"));
        assert!(md.contains("## 2. Numeric Amount Distributions"));
        assert!(md.contains("## 7. Graph & Relational Structure"));
        assert!(md.contains("## 8. Isolated Laundering Calibration Summary (D08)"));
    }
}
