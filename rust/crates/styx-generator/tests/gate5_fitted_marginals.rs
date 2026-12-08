//! Gate 5 integration verification: loads real `ProfileBundle` artifacts from disk,
//! fits every v1 model (`fit -> Params`), and verifies `1e6` draws reproduce each
//! sampler's own fitted marginal within analytical `5-sigma` / DKW tolerance bands.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use styx_core::format::PaymentFormat;
use styx_core::ids::BankId;
use styx_core::money::CurrencyCode;
use styx_data::config::AdapterConfig;
use styx_data::engine::convert_csv;
use styx_data::profile::config::ProfileConfig;
use styx_data::profile::engine::run_full_profiler;
use styx_generator::loader::ProfileBundle;
use styx_generator::models::account::{AccountPopulationModel, V1AccountPopulationModel};
use styx_generator::models::amount::{
    AmountKey, AmountModel, FxModel, KNOT_PROBS, V1AmountModel, V1FxModel,
};
use styx_generator::models::categorical::{AliasTable, CategoricalModel, V1CategoricalModel};
use styx_generator::models::counterparty::{
    CounterpartyModel, CounterpartyRequest, V1CounterpartyModel,
};
use styx_generator::models::temporal::{TemporalModel, V1TemporalModel};
use styx_generator::rng::PhiloxRng;
use tempfile::TempDir;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// Reconstructs exact probability mass per outcome from an [`AliasTable`] and asserts
/// internal probability validity (`prob[i] in [0, 1]`, `alias[i] < K`, sum == 1.0).
fn exact_alias_probs<T: Ord + Clone>(table: &AliasTable<T>) -> BTreeMap<T, f64> {
    let k = table.outcomes.len();
    assert!(k > 0, "AliasTable must be non-empty");
    assert_eq!(table.prob.len(), k);
    assert_eq!(table.alias.len(), k);

    let inv_k = 1.0 / (k as f64);
    let mut probs: BTreeMap<T, f64> = BTreeMap::new();
    for i in 0..k {
        let p = table.prob[i];
        let a = table.alias[i];
        assert!(
            p.is_finite() && (0.0..=1.0).contains(&p),
            "invalid bucket prob {p}"
        );
        assert!(a < k, "alias index {a} out of bounds {k}");
        *probs.entry(table.outcomes[i].clone()).or_insert(0.0) += p * inv_k;
        *probs.entry(table.outcomes[a].clone()).or_insert(0.0) += (1.0 - p) * inv_k;
    }

    let sum: f64 = probs.values().sum();
    assert!(
        (sum - 1.0).abs() < 1e-12,
        "alias probabilities sum to {sum}"
    );
    probs
}

fn write_gate5_fixture_csv(path: &Path) -> std::io::Result<()> {
    let mut body = String::from(
        "Timestamp,From Bank,Account,To Bank,Account,Amount Received,Receiving Currency,Amount Paid,Payment Currency,Payment Format,Is Laundering\n",
    );

    // 60 non-whole USD|ACH rows (>= min_stratum_size=30) spanning distinct hours & amounts
    for i in 0..60_u64 {
        let hour = (i % 12) * 2;
        let cents = 13 + (i % 79);
        let dollars = 10 + i * 25;
        let src_acc = format!("A{}", (i % 15) + 1);
        let dst_acc = format!("A{}", ((i + 3) % 15) + 1);
        let src_bank = if i % 3 == 0 { "B1" } else { "B2" };
        let dst_bank = if i % 4 == 0 { "B1" } else { "B3" };
        body.push_str(&format!(
            "2022/09/01 {hour:02}:15,{src_bank},{src_acc},{dst_bank},{dst_acc},{dollars}.{cents:02},US Dollar,{dollars}.{cents:02},US Dollar,ACH,0\n"
        ));
    }

    // 5 sparse USD|Wire rows (< min_stratum_size=30) to test currency-level fallback
    for _ in 0..5_u64 {
        body.push_str("2022/09/01 10:30,B1,A1,B2,A2,55.25,US Dollar,55.25,US Dollar,Wire,0\n");
    }

    // 35 cross-currency EUR->USD Wire rows (>= min_stratum_size=30) with 1.10 FX ratio
    for i in 0..35_u64 {
        let paid = 100 + i * 5;
        let recv = (paid as f64) * 1.10;
        body.push_str(&format!(
            "2022/09/01 14:00,B2,A4,B3,A5,{recv:.2},US Dollar,{paid}.00,Euro,Wire,0\n"
        ));
    }

    // 20 self-loop Reinvestment rows
    for i in 0..20_u64 {
        let acc = format!("A{}", (i % 10) + 1);
        body.push_str(&format!(
            "2022/09/01 18:45,B1,{acc},B1,{acc},250.37,US Dollar,250.37,US Dollar,Reinvestment,0\n"
        ));
    }

    fs::write(path, &body)
}

#[test]
fn gate5_all_five_models_fit_from_profile_bundle_and_reproduce_marginals_at_1e6_draws() {
    let root = repo_root();
    let adapter_cfg =
        AdapterConfig::from_path(&root.join("configs/adapters/ibm_aml_hi_small.toml")).unwrap();
    let currencies = adapter_cfg.currency_table().unwrap();
    let profile_cfg = ProfileConfig::from_path(&root.join("configs/profile.toml")).unwrap();

    let tmp = TempDir::new().unwrap();
    let raw_csv = tmp.path().join("gate5_fixture.csv");
    let processed_dir = tmp.path().join("processed");
    let profile_dir = tmp.path().join("profile");

    write_gate5_fixture_csv(&raw_csv).unwrap();
    convert_csv(&raw_csv, &adapter_cfg, &processed_dir, 64).unwrap();
    run_full_profiler(
        &processed_dir,
        None,
        &adapter_cfg,
        &profile_cfg,
        &profile_dir,
    )
    .unwrap();

    // Pure load via ProfileBundle (reads normal/profile.json + sidecars)
    let bundle = ProfileBundle::load_from_dir(&profile_dir).unwrap();
    let n = 1_000_000_usize;

    // 1. CategoricalModel: fit + 1e6 draws against fitted format & destination_bank marginals
    let cat_model = V1CategoricalModel;
    let cat_params = cat_model.fit(&bundle).unwrap();
    let fitted_fmt_probs = exact_alias_probs(&cat_params.format_marginal);

    let mut rng_cat = PhiloxRng::new(0x5759_5805, 1);
    let mut fmt_counts: BTreeMap<PaymentFormat, usize> = BTreeMap::new();
    for _ in 0..n {
        let f = cat_model.sample_format(&cat_params, None, 0.0, &mut rng_cat);
        *fmt_counts.entry(f).or_insert(0) += 1;
    }
    for (fmt, p_true) in &fitted_fmt_probs {
        let p_hat = (*fmt_counts.get(fmt).unwrap_or(&0) as f64) / (n as f64);
        let tol = 5.0 * (p_true * (1.0 - p_true) / (n as f64)).sqrt() + 1e-6;
        assert!(
            (p_hat - p_true).abs() <= tol,
            "format `{}`: p_hat={p_hat:.6} vs fitted={p_true:.6} (tol={tol:.6})",
            fmt.as_str()
        );
    }

    // Verify Dirichlet-smoothed destination_bank | source_bank = BankId(1)
    let b1 = BankId::new(1).unwrap();
    let global_bank_probs = exact_alias_probs(&cat_params.dest_bank_global);
    let row_b1 = cat_params.dest_bank_by_source.get(&1).unwrap();
    let emp_b1_probs = exact_alias_probs(&row_b1.edges);
    let p_emp = (row_b1.total_count as f64)
        / ((row_b1.total_count as f64) + cat_params.dirichlet_alpha_bank);
    let mut expected_b1_dst: BTreeMap<BankId, f64> = BTreeMap::new();
    for (bank, p) in &global_bank_probs {
        *expected_b1_dst.entry(*bank).or_insert(0.0) += (1.0 - p_emp) * p;
    }
    for (bank, p) in &emp_b1_probs {
        *expected_b1_dst.entry(*bank).or_insert(0.0) += p_emp * p;
    }

    let mut dst_counts: BTreeMap<BankId, usize> = BTreeMap::new();
    for _ in 0..n {
        let d = cat_model.sample_destination_bank(&cat_params, b1, &mut rng_cat);
        *dst_counts.entry(d).or_insert(0) += 1;
    }
    for (bank, p_true) in &expected_b1_dst {
        let p_hat = (*dst_counts.get(bank).unwrap_or(&0) as f64) / (n as f64);
        let tol = 5.0 * (p_true * (1.0 - p_true) / (n as f64)).sqrt() + 1e-6;
        assert!(
            (p_hat - p_true).abs() <= tol,
            "dest_bank {}: p_hat={p_hat:.6} vs fitted={p_true:.6} (tol={tol:.6})",
            bank.get()
        );
    }

    // 2. AmountModel & FxModel: verify sparse stratum fallback + DKW 1e6 check + FX accuracy
    let amt_model = V1AmountModel;
    let amt_params = amt_model.fit(&bundle.normal, &currencies, 0.0).unwrap();
    assert!(
        amt_params
            .by_stratum
            .contains_key(&("USD".to_string(), "ACH".to_string()))
    );
    assert!(
        !amt_params
            .by_stratum
            .contains_key(&("USD".to_string(), "Wire".to_string())),
        "sparse USD|Wire (< 30 rows) must back off to currency-level grid"
    );

    let usd = CurrencyCode::new("USD").unwrap();
    let eur = CurrencyCode::new("EUR").unwrap();
    let ach = PaymentFormat::new("ACH").unwrap();
    let wire = PaymentFormat::new("Wire").unwrap();
    let key_ach = AmountKey {
        currency: usd.clone(),
        format: ach,
    };
    let key_wire = AmountKey {
        currency: usd.clone(),
        format: wire,
    };

    let mut rng_amt = PhiloxRng::new(0x5759_5805, 2);
    let usd_fallback = &amt_params.by_currency["USD"];
    for _ in 0..1_000 {
        let fallback_amt = amt_model.sample(&amt_params, &key_wire, &mut rng_amt);
        assert!(fallback_amt >= usd_fallback.min_minor && fallback_amt <= usd_fallback.max_minor);
    }

    let ach_stratum = &amt_params.by_stratum[&("USD".to_string(), "ACH".to_string())];
    let mut logs = Vec::with_capacity(n);
    for _ in 0..n {
        let minor = amt_model.sample(&amt_params, &key_ach, &mut rng_amt);
        assert!(minor >= ach_stratum.min_minor && minor <= ach_stratum.max_minor);
        logs.push(((minor as f64) / 100.0).ln());
    }
    let dkw_tol = (2.0_f64 * (n as f64)).ln().sqrt() / (2.0_f64 * (n as f64)).sqrt();
    for (idx, &p_target) in KNOT_PROBS.iter().enumerate().skip(1).take(11) {
        let knot = ach_stratum.log_knots[idx];
        let emp_cdf = (logs.iter().filter(|&&y| y <= knot + 1e-6).count() as f64) / (n as f64);
        assert!(
            (emp_cdf - p_target).abs() <= dkw_tol,
            "USD|ACH knot p={p_target}: emp_cdf={emp_cdf:.5} vs target={p_target:.5} (dkw_tol={dkw_tol:.5})"
        );
    }

    let fx_model = V1FxModel;
    let fx_params = fx_model.fit(&bundle.normal, &currencies).unwrap();
    for _ in 0..1_000 {
        assert_eq!(
            fx_model.sample(&fx_params, 12_345, &usd, &usd, &mut rng_amt),
            12_345
        );
        let recv_usd = fx_model.sample(&fx_params, 10_000, &eur, &usd, &mut rng_amt);
        assert!(
            (10_990..=11_010).contains(&recv_usd),
            "EUR->USD 1.10x got {recv_usd}"
        );
    }

    // 3. TemporalModel: fit + 1e6 draws against fitted hourly_slot_table marginal
    let tmp_model = V1TemporalModel;
    let tmp_params = tmp_model.fit(&bundle.normal, None).unwrap();
    let fitted_slots = exact_alias_probs(&tmp_params.hourly_slot_table);

    let mut rng_tmp = PhiloxRng::new(0x5759_5805, 3);
    let timestamps = tmp_model.sample_timestamps(&tmp_params, n as u64, &mut rng_tmp);
    assert_eq!(timestamps.len(), n);

    let mut slot_counts: BTreeMap<u64, usize> = BTreeMap::new();
    for w in timestamps.windows(2) {
        assert!(w[0].epoch_secs <= w[1].epoch_secs);
    }
    for ts in &timestamps {
        assert_eq!(ts.epoch_secs % 60, 0);
        let slot = u64::try_from((ts.epoch_secs - tmp_params.start_epoch_secs) / 3_600).unwrap();
        *slot_counts.entry(slot).or_insert(0) += 1;
    }
    for (slot, p_true) in &fitted_slots {
        let p_hat = (*slot_counts.get(slot).unwrap_or(&0) as f64) / (n as f64);
        let tol = 5.0 * (p_true * (1.0 - p_true) / (n as f64)).sqrt() + 1e-6;
        assert!(
            (p_hat - p_true).abs() <= tol,
            "temporal slot {slot}: p_hat={p_hat:.6} vs fitted={p_true:.6} (tol={tol:.6})"
        );
    }

    // 4. AccountPopulationModel: fit + verify class marginal on 100k minted accounts
    let acc_model = V1AccountPopulationModel;
    let mut acc_params = acc_model.fit(&bundle.normal, 1.0).unwrap();
    acc_params.reference_tx_count = 100_000;
    acc_params.reference_active_accounts = 100_000;
    let fitted_classes = exact_alias_probs(&acc_params.class_table);

    let mut rng_acc = PhiloxRng::new(0x5759_5805, 4);
    let pop = acc_model.sample_population(&acc_params, 100_000, &mut rng_acc);
    assert_eq!(pop.len(), 100_000);
    let mut class_counts: BTreeMap<u8, usize> = BTreeMap::new();
    for a in &pop {
        *class_counts.entry(a.activity_class).or_insert(0) += 1;
    }
    for (cid, p_true) in &fitted_classes {
        let p_hat = (*class_counts.get(cid).unwrap_or(&0) as f64) / 100_000.0;
        let tol = 5.0 * (p_true * (1.0 - p_true) / 100_000.0).sqrt() + 1e-6;
        assert!(
            (p_hat - p_true).abs() <= tol,
            "activity_class {cid}: p_hat={p_hat:.6} vs fitted={p_true:.6} (tol={tol:.6})"
        );
    }

    // 5. CounterpartyModel: fit + 1e6 draws reproduce fitted overall self_loop_rate
    let cp_model = V1CounterpartyModel;
    let cp_params = cp_model.fit(&bundle).unwrap();
    let small_pop = acc_model.sample_population(
        &acc_model.fit(&bundle.normal, 0.85).unwrap(),
        120,
        &mut rng_acc,
    );
    let mut cp_state = cp_model.init_state(&cp_params, &small_pop);
    let mut rng_cp = PhiloxRng::new(0x5759_5805, 5);

    let mut self_loops = 0_usize;
    for i in 0..n {
        let src = &small_pop[i % small_pop.len()];
        let fmt = cat_model.sample_format(&cat_params, None, 0.0, &mut rng_cp);
        let req = CounterpartyRequest {
            source_account: src.account_id,
            source_bank: src.home_bank,
            activity_class: src.activity_class,
            format: fmt,
        };
        let (_dst_bank, dst_acc) = cp_model.sample(&cp_params, &mut cp_state, &req, &mut rng_cp);
        if dst_acc == src.account_id {
            self_loops += 1;
        }
    }
    let expected_self: f64 = fitted_fmt_probs
        .iter()
        .map(|(f, p_f)| {
            let p_s = cp_params
                .self_loop_prob_by_format
                .get(f.as_str())
                .copied()
                .unwrap_or(cp_params.default_self_loop_prob);
            p_f * p_s
        })
        .sum();
    let self_hat = (self_loops as f64) / (n as f64);
    let tol_self = 5.0 * (expected_self * (1.0 - expected_self) / (n as f64)).sqrt() + 1e-6;
    assert!(
        (self_hat - expected_self).abs() <= tol_self,
        "fitted self_loop_rate: hat={self_hat:.6} vs expected={expected_self:.6} (tol={tol_self:.6})"
    );
}

#[test]
fn gate5_fits_real_hi_small_profile_if_present() {
    let root = repo_root();
    let hi_small_dir = root.join("output/profiles/ibm_aml_hi_small");
    if !hi_small_dir.join("normal/profile.json").exists() {
        return;
    }

    let adapter_cfg =
        AdapterConfig::from_path(&root.join("configs/adapters/ibm_aml_hi_small.toml")).unwrap();
    let currencies = adapter_cfg.currency_table().unwrap();
    let bundle = ProfileBundle::load_from_dir(&hi_small_dir).unwrap();

    let cat_params = V1CategoricalModel.fit(&bundle).unwrap();
    let amt_params = V1AmountModel
        .fit(&bundle.normal, &currencies, 0.25)
        .unwrap();
    let fx_params = V1FxModel.fit(&bundle.normal, &currencies).unwrap();
    let tmp_params = V1TemporalModel.fit(&bundle.normal, None).unwrap();
    let acc_params = V1AccountPopulationModel.fit(&bundle.normal, 0.85).unwrap();
    let cp_params = V1CounterpartyModel.fit(&bundle).unwrap();

    // Verify all fitted alias tables conserve probability = 1.0 and HI-Small scaling reproduces 515,011 active
    let _ = exact_alias_probs(&cat_params.format_marginal);
    let _ = exact_alias_probs(&cat_params.currency_sent_marginal);
    let _ = exact_alias_probs(&cat_params.dest_bank_global);
    let _ = exact_alias_probs(&tmp_params.hourly_slot_table);
    let _ = exact_alias_probs(&acc_params.class_table);

    assert!(
        amt_params
            .by_stratum
            .contains_key(&("USD".to_string(), "Cheque".to_string()))
    );
    assert!(
        amt_params
            .by_stratum
            .contains_key(&("BTC".to_string(), "Bitcoin".to_string()))
    );
    assert!((fx_params.same_currency_exact_match_rate - 1.0).abs() < 1e-12);
    assert_eq!(acc_params.reference_active_accounts, 515_011);
    assert_eq!(cp_params.repeat_stickiness_theta.len(), 5);
}
