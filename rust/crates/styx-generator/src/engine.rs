//! Event-time, batched normal-population CPU transaction generator (Level 3 of `docs/MODEL_SPEC.md`).
//!
//! - Pure per-index Stage A synthesis (`D12`) partitioned across `std::thread::scope` workers.
//! - Sequential Stage B counterparty resolution, `AccountRegistry` history updates, and `INV-T*`
//!   validation in strict ascending `(timestamp, transaction_id)` order.
//! - Zero fraud or laundering logic anywhere in this crate.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use styx_core::format::{PaymentFormat, PaymentFormatTable};
use styx_core::ids::{AccountId, BankId, TransactionId};
use styx_core::money::{CurrencyCode, CurrencyTable, Money};
use styx_core::rng::{PhiloxStream, RngDomain, StreamRng};
use styx_core::time::{SimTimestamp, TimeResolution};
use styx_core::transaction::Transaction;
use styx_core::validation::{InMemoryRegistryView, validate_transaction};

use crate::error::GeneratorError;
use crate::loader::ProfileBundle;
use crate::models::account::{
    AccountAttributes, AccountPopulationModel, AccountPopulationParams, V1AccountPopulationModel,
};
use crate::models::amount::{
    AmountKey, AmountModel, AmountParams, FxModel, FxParams, V1AmountModel, V1FxModel,
};
use crate::models::categorical::{
    AliasTable, CategoricalModel, CategoricalParams, V1CategoricalModel,
};
use crate::models::counterparty::{
    CounterpartyModel, CounterpartyParams, CounterpartyRequest, CounterpartyState,
    V1CounterpartyModel,
};
use crate::models::temporal::{TemporalModel, TemporalParams, V1TemporalModel};
use crate::registry::AccountRegistry;

/// Explicit domain-separated seeds for normal-population generation (`D11`, `D12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GeneratorSeeds {
    /// Master seed for `RngDomain::IdMint` and `AccountRegistry` Level-2 construction.
    pub population_seed: u64,
    /// Master seed for `RngDomain::Behaviour` and `RngDomain::Ordering` transaction synthesis.
    pub behaviour_seed: u64,
}

/// Configuration for [`NormalTransactionGenerator`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratorConfig {
    /// Total number of normal transactions to generate.
    pub target_tx_count: u64,
    /// Number of transactions emitted per [`TransactionBatch`] (default `25_000`).
    pub batch_size: usize,
    /// Worker thread count for pure Stage A synthesis (`1` = single-threaded; output is identical
    /// across any `num_threads >= 1`).
    pub num_threads: usize,
    /// Intra-bin log-space smoothing width in `[0.0, 1.0]` for `V1AmountModel`.
    pub amount_jitter_scale: f64,
    /// Probability that an account uses its preferred payment format / currency.
    pub preference_affinity: f64,
    /// Sublinear Heaps' population scaling exponent (`beta`, default `0.85`).
    pub scaling_exponent: f64,
    /// Optional simulation horizon in seconds (defaults to profile `total_span_secs`).
    pub horizon_secs: Option<i64>,
    /// In release builds, run `validate_transaction` on every N-th transaction (debug/test: every tx).
    pub release_validation_stride: usize,
}

impl Default for GeneratorConfig {
    fn default() -> Self {
        Self {
            target_tx_count: 100_000,
            batch_size: 25_000,
            num_threads: 1,
            amount_jitter_scale: 0.25,
            preference_affinity: 0.70,
            scaling_exponent: 0.85,
            horizon_secs: None,
            release_validation_stride: 1_024,
        }
    }
}

/// One emitted batch of normal transactions in canonical `(timestamp, transaction_id)` order.
#[derive(Debug, Clone)]
pub struct TransactionBatch {
    /// Zero-based sequential batch number.
    pub batch_index: u64,
    /// Zero-based index of the first transaction in this batch.
    pub start_tx_idx: u64,
    /// Emitted transactions (`<= config.batch_size`).
    pub transactions: Vec<Transaction>,
}

/// Pure, index-partitionable Stage A output before sequential counterparty & history commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreTransaction {
    /// Zero-based transaction index (`TransactionId = tx_idx + 1`).
    pub tx_idx: u64,
    /// Source account dense slot in `active_accounts`.
    pub from_slot: usize,
    /// Sampled payment format.
    pub payment_format: PaymentFormat,
    /// Sampled sent currency.
    pub currency_sent: CurrencyCode,
    /// Sampled received currency.
    pub currency_received: CurrencyCode,
    /// Sampled sent amount in non-negative minor units.
    pub amount_sent_minor: i64,
    /// Sampled received amount in non-negative minor units.
    pub amount_received_minor: i64,
}

/// Streaming hourly-bucket timestamp cursor guaranteeing non-decreasing `SimTimestamp` (`INV-S3`)
/// with `O(max_hour_count)` memory.
#[derive(Debug, Clone)]
struct EventTimeSchedule {
    start_epoch_secs: i64,
    resolution: TimeResolution,
    hourly_counts: Vec<u64>,
    current_hour: usize,
    current_bucket: Vec<SimTimestamp>,
    bucket_pos: usize,
    behaviour_seed: u64,
}

impl EventTimeSchedule {
    fn new(params: &TemporalParams, target_tx_count: u64, behaviour_seed: u64) -> Self {
        let num_hours = usize::try_from(params.total_hours).unwrap_or(1).max(1);
        let mut hourly_counts = vec![0_u64; num_hours];
        let mut rng = PhiloxStream::from_domain(behaviour_seed, RngDomain::Ordering, u64::MAX);

        for _ in 0..target_tx_count {
            let slot = usize::try_from(*params.hourly_slot_table.sample(&mut rng))
                .unwrap_or(0)
                .min(num_hours - 1);
            hourly_counts[slot] = hourly_counts[slot].saturating_add(1);
        }

        Self {
            start_epoch_secs: params.start_epoch_secs,
            resolution: params.resolution,
            hourly_counts,
            current_hour: 0,
            current_bucket: Vec::new(),
            bucket_pos: 0,
            behaviour_seed,
        }
    }

    fn next_timestamp(&mut self) -> SimTimestamp {
        let step = step_secs(self.resolution);
        while self.bucket_pos >= self.current_bucket.len() {
            if self.current_hour >= self.hourly_counts.len() {
                let fallback = self.start_epoch_secs;
                return SimTimestamp::new(fallback, self.resolution).unwrap_or(SimTimestamp {
                    epoch_secs: fallback,
                });
            }
            let h = self.current_hour;
            self.current_hour += 1;
            let count = self.hourly_counts[h];
            if count == 0 {
                continue;
            }

            // Dedicated per-hour substream under Ordering domain (distinct from tx_idx streams)
            let hour_substream = (1_u64 << 62) | (h as u64);
            let mut rng =
                PhiloxStream::from_domain(self.behaviour_seed, RngDomain::Ordering, hour_substream);
            let base = self.start_epoch_secs + i64::try_from(h).unwrap_or(0).saturating_mul(3_600);

            self.current_bucket.clear();
            self.current_bucket
                .reserve(usize::try_from(count).unwrap_or(0));
            for _ in 0..count {
                let offset = i64::try_from(rng.gen_index(3_600)).unwrap_or(0);
                let raw = base + offset;
                let aligned = raw - raw.rem_euclid(step);
                let ts = SimTimestamp::new(aligned, self.resolution).unwrap_or(SimTimestamp {
                    epoch_secs: aligned,
                });
                self.current_bucket.push(ts);
            }
            self.current_bucket.sort_by_key(|t| t.epoch_secs);
            self.bucket_pos = 0;
        }

        let ts = self.current_bucket[self.bucket_pos];
        self.bucket_pos += 1;
        ts
    }
}

/// Pure, index-partitionable Stage A synthesis context shared read-only across worker threads.
struct StageAContext {
    active_accounts: Vec<AccountAttributes>,
    source_account_table: AliasTable<usize>,
    categorical_params: CategoricalParams,
    amount_params: AmountParams,
    fx_params: FxParams,
    preference_affinity: f64,
    behaviour_seed: u64,
}

impl StageAContext {
    /// Synthesizes a pure slice of [`PreTransaction`]s for `start_idx..end_idx`.
    fn synthesize_range(&self, start_idx: u64, end_idx: u64) -> Vec<PreTransaction> {
        let len = usize::try_from(end_idx.saturating_sub(start_idx)).unwrap_or(0);
        let mut out = Vec::with_capacity(len);
        let cat_model = V1CategoricalModel;
        let amt_model = V1AmountModel;
        let fx_model = V1FxModel;

        for tx_idx in start_idx..end_idx {
            let mut rng =
                PhiloxStream::from_domain(self.behaviour_seed, RngDomain::Behaviour, tx_idx);
            let from_slot = *self.source_account_table.sample(&mut rng);
            let src = &self.active_accounts[from_slot];

            let payment_format = cat_model.sample_format(
                &self.categorical_params,
                Some(&src.preferred_format),
                self.preference_affinity,
                &mut rng,
            );
            let currency_sent = cat_model.sample_currency_sent(
                &self.categorical_params,
                &payment_format,
                Some(&src.preferred_currency),
                self.preference_affinity,
                &mut rng,
            );
            let currency_received = cat_model.sample_currency_received(
                &self.categorical_params,
                &currency_sent,
                &mut rng,
            );

            let amt_key = AmountKey {
                currency: currency_sent.clone(),
                format: payment_format.clone(),
            };
            let amount_sent_minor = amt_model.sample(&self.amount_params, &amt_key, &mut rng);
            let amount_received_minor = fx_model.sample(
                &self.fx_params,
                amount_sent_minor,
                &currency_sent,
                &currency_received,
                &mut rng,
            );

            out.push(PreTransaction {
                tx_idx,
                from_slot,
                payment_format,
                currency_sent,
                currency_received,
                amount_sent_minor,
                amount_received_minor,
            });
        }

        out
    }
}

/// Streaming, batched CPU generator for normal-population transactions (`docs/MODEL_SPEC.md`).
pub struct NormalTransactionGenerator {
    config: GeneratorConfig,
    seeds: GeneratorSeeds,
    registry: AccountRegistry,
    stage_a: StageAContext,
    counterparty_params: CounterpartyParams,
    counterparty_state: CounterpartyState,
    schedule: EventTimeSchedule,
    validation_ctx: InMemoryRegistryView,
    emitted_count: u64,
    next_batch_index: u64,
}

impl NormalTransactionGenerator {
    /// Fits all v1 models from `bundle`, builds the synthetic [`AccountRegistry`], and
    /// prepares the streaming event-time generator.
    pub fn new(
        bundle: &ProfileBundle,
        currencies: CurrencyTable,
        formats: PaymentFormatTable,
        seeds: GeneratorSeeds,
        config: GeneratorConfig,
    ) -> Result<Self, GeneratorError> {
        if config.batch_size == 0 {
            return Err(GeneratorError::InvalidModelData(
                "GeneratorConfig.batch_size must be >= 1".to_string(),
            ));
        }

        let acc_params: AccountPopulationParams =
            V1AccountPopulationModel.fit(&bundle.normal, config.scaling_exponent)?;
        let categorical_params = V1CategoricalModel.fit(bundle)?;
        let amount_params =
            V1AmountModel.fit(&bundle.normal, &currencies, config.amount_jitter_scale)?;
        let fx_params = V1FxModel.fit(&bundle.normal, &currencies)?;
        let temporal_params = V1TemporalModel.fit(&bundle.normal, config.horizon_secs)?;
        let counterparty_params = V1CounterpartyModel.fit(bundle)?;

        // Build Level-2 synthetic account & bank registry (thread-count independent).
        let registry = AccountRegistry::build_with_threads(
            seeds.population_seed,
            &acc_params,
            config.target_tx_count,
            config.num_threads,
        )?;

        // Materialize active accounts for O(1) weighted source sampling and counterparty pools.
        let mut active_accounts = Vec::with_capacity(registry.account_count());
        let mut source_weights = Vec::with_capacity(registry.account_count());
        for rec in registry.iter_accounts() {
            if rec.is_dormant || rec.activity_rate <= 0.0 {
                continue;
            }
            let fmt = registry.format_of(rec).cloned().ok_or_else(|| {
                GeneratorError::InvalidModelData("missing interned format".into())
            })?;
            let curr = registry.currency_of(rec).cloned().ok_or_else(|| {
                GeneratorError::InvalidModelData("missing interned currency".into())
            })?;
            let slot = active_accounts.len();
            source_weights.push((slot, rec.activity_rate));
            active_accounts.push(AccountAttributes {
                account_id: rec.account_id,
                activity_class: rec.activity_class,
                activity_weight: rec.activity_rate,
                home_bank: rec.home_bank,
                preferred_format: fmt,
                preferred_currency: curr,
                is_dormant: false,
            });
        }

        let source_account_table = AliasTable::from_weighted(source_weights)?;
        let counterparty_state =
            V1CounterpartyModel.init_state(&counterparty_params, &active_accounts);

        let schedule = EventTimeSchedule::new(
            &temporal_params,
            config.target_tx_count,
            seeds.behaviour_seed,
        );

        // Build InMemoryRegistryView for INV-T1..T8 checks.
        let banks: BTreeSet<BankId> = registry.iter_banks().map(|b| b.bank_id).collect();
        let accounts: BTreeSet<AccountId> =
            registry.iter_accounts().map(|a| a.account_id).collect();

        let validation_ctx = InMemoryRegistryView {
            banks,
            accounts,
            currencies,
            formats,
            resolution: temporal_params.resolution,
            num_activity_classes: 1,
        };

        let stage_a = StageAContext {
            active_accounts,
            source_account_table,
            categorical_params,
            amount_params,
            fx_params,
            preference_affinity: config.preference_affinity.clamp(0.0, 1.0),
            behaviour_seed: seeds.behaviour_seed,
        };

        Ok(Self {
            config,
            seeds,
            registry,
            stage_a,
            counterparty_params,
            counterparty_state,
            schedule,
            validation_ctx,
            emitted_count: 0,
            next_batch_index: 0,
        })
    }

    /// Exposes pure Stage A synthesis for a specific index range `[start_idx..end_idx)`
    /// (useful for range-purity verification and future distributed/GPU execution).
    #[must_use]
    pub fn synthesize_pre_batch(&self, start_idx: u64, end_idx: u64) -> Vec<PreTransaction> {
        self.stage_a.synthesize_range(start_idx, end_idx)
    }

    /// Generates the next batch of up to `config.batch_size` transactions, or `None` when
    /// `target_tx_count` transactions have been emitted.
    pub fn next_batch(&mut self) -> Option<Result<TransactionBatch, GeneratorError>> {
        if self.emitted_count >= self.config.target_tx_count {
            return None;
        }

        let start_idx = self.emitted_count;
        let remaining = self.config.target_tx_count - start_idx;
        let count = remaining.min(u64::try_from(self.config.batch_size).unwrap_or(u64::MAX));
        let end_idx = start_idx + count;

        // Stage A: pure index-partitioned synthesis (parallelized via std::thread::scope).
        let workers = self
            .config
            .num_threads
            .max(1)
            .min(usize::try_from(count).unwrap_or(1).max(1));

        let pre_txs: Vec<PreTransaction> = if workers == 1 {
            self.stage_a.synthesize_range(start_idx, end_idx)
        } else {
            let chunk_size = count.div_ceil(workers as u64);
            let mut merged = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(workers);
                let stage_a = &self.stage_a;
                let mut cur = start_idx;
                while cur < end_idx {
                    let hi = (cur + chunk_size).min(end_idx);
                    handles.push(s.spawn(move || stage_a.synthesize_range(cur, hi)));
                    cur = hi;
                }
                for h in handles {
                    if let Ok(part) = h.join() {
                        merged.extend(part);
                    }
                }
            });
            merged
        };

        // Stage B: sequential index-order merge, counterparty resolution, registry update, validation.
        let mut transactions = Vec::with_capacity(pre_txs.len());
        let cp_model = V1CounterpartyModel;
        let stride = self.config.release_validation_stride.max(1) as u64;

        for pre in pre_txs {
            let timestamp = self.schedule.next_timestamp();
            let src = &self.stage_a.active_accounts[pre.from_slot];

            let mut cp_rng = PhiloxStream::from_domain(
                self.seeds.behaviour_seed,
                RngDomain::Ordering,
                pre.tx_idx,
            );
            let cp_req = CounterpartyRequest {
                source_account: src.account_id,
                source_bank: src.home_bank,
                activity_class: src.activity_class,
                format: pre.payment_format.clone(),
            };
            let (to_bank, to_account) = cp_model.sample(
                &self.counterparty_params,
                &mut self.counterparty_state,
                &cp_req,
                &mut cp_rng,
            );

            self.registry.record_transaction(
                src.account_id,
                to_account,
                timestamp.epoch_secs,
                pre.amount_sent_minor,
                pre.amount_received_minor,
            );

            let tx_id = match TransactionId::new(pre.tx_idx + 1) {
                Ok(id) => id,
                Err(e) => {
                    return Some(Err(GeneratorError::InvalidModelData(format!(
                        "failed to mint TransactionId {}: {e}",
                        pre.tx_idx + 1
                    ))));
                }
            };

            let tx = Transaction {
                transaction_id: tx_id,
                timestamp,
                source_bank: src.home_bank,
                source_account: src.account_id,
                destination_bank: to_bank,
                destination_account: to_account,
                amount_received: Money::new(pre.amount_received_minor, pre.currency_received),
                amount_sent: Money::new(pre.amount_sent_minor, pre.currency_sent),
                payment_format: pre.payment_format,
                extensions: None,
            };

            let should_validate =
                cfg!(any(debug_assertions, test)) || pre.tx_idx.is_multiple_of(stride);
            if should_validate
                && let Err(violations) = validate_transaction(&tx, &self.validation_ctx)
            {
                return Some(Err(GeneratorError::InvalidModelData(format!(
                    "generated invalid transaction {}: {:?}",
                    tx.transaction_id, violations
                ))));
            }

            transactions.push(tx);
        }

        let batch_index = self.next_batch_index;
        self.next_batch_index += 1;
        self.emitted_count = end_idx;

        Some(Ok(TransactionBatch {
            batch_index,
            start_tx_idx: start_idx,
            transactions,
        }))
    }

    /// Borrows the live [`AccountRegistry`].
    #[must_use]
    pub const fn registry(&self) -> &AccountRegistry {
        &self.registry
    }

    /// Consumes the generator and returns the final [`AccountRegistry`] with updated histories.
    #[must_use]
    pub fn into_registry(self) -> AccountRegistry {
        self.registry
    }
}

impl Iterator for NormalTransactionGenerator {
    type Item = Result<TransactionBatch, GeneratorError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.next_batch()
    }
}

/// Computes a canonical SHA-256 hex digest over a slice of [`Transaction`]s for
/// cross-run and cross-thread-count determinism verification.
#[must_use]
pub fn hash_transactions(txs: &[Transaction]) -> String {
    let mut hasher = Sha256::new();
    update_transaction_hasher(&mut hasher, txs);
    bytes_to_hex(&hasher.finalize())
}

/// Feeds a batch of [`Transaction`]s into an incremental SHA-256 hasher.
pub fn update_transaction_hasher(hasher: &mut Sha256, txs: &[Transaction]) {
    for tx in txs {
        hasher.update(tx.transaction_id.get().to_le_bytes());
        hasher.update(tx.timestamp.epoch_secs.to_le_bytes());
        hasher.update(tx.source_bank.get().to_le_bytes());
        hasher.update(tx.source_account.get().to_le_bytes());
        hasher.update(tx.destination_bank.get().to_le_bytes());
        hasher.update(tx.destination_account.get().to_le_bytes());
        hasher.update(tx.amount_sent.minor_units.to_le_bytes());
        hasher.update(tx.amount_sent.currency.as_str().as_bytes());
        hasher.update(b"|");
        hasher.update(tx.amount_received.minor_units.to_le_bytes());
        hasher.update(tx.amount_received.currency.as_str().as_bytes());
        hasher.update(b"|");
        hasher.update(tx.payment_format.as_str().as_bytes());
        hasher.update(b"\n");
    }
}

/// Finalizes an incremental transaction SHA-256 hasher into lowercase hex.
#[must_use]
pub fn finalize_transaction_hasher(hasher: Sha256) -> String {
    bytes_to_hex(&hasher.finalize())
}

const fn step_secs(resolution: TimeResolution) -> i64 {
    match resolution {
        TimeResolution::Minute => 60,
        TimeResolution::Second => 1,
    }
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}
