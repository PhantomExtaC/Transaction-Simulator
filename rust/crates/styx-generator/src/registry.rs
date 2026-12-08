//! Synthetic bank and account registries with opaque ID minting (`D11`, `D14`),
//! hierarchical Level-2 attribute construction, bounded per-account history,
//! and a read-only [`RegistryView`] for validators.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use styx_core::format::PaymentFormat;
use styx_core::ids::{AccountId, BankId};
use styx_core::money::CurrencyCode;
use styx_core::rng::{PhiloxStream, RngDomain, StreamRng};

use crate::error::GeneratorError;
use crate::models::account::AccountPopulationParams;

/// Hard upper bound on stored counterparty slot indices per account (`64 * 4 B = 256 B` max).
pub const MAX_HISTORY_COUNTERPARTIES: usize = 64;

/// Single opaque ID minting mechanism backed exclusively by [`RngDomain::IdMint`] (`D11`, `D14`).
///
/// Minted IDs are drawn uniformly from the full non-zero integer space with collision rejection.
/// They carry no information about original dataset IDs, creation order, activity class,
/// dormancy, home bank, or fraud involvement.
#[derive(Debug, Clone)]
pub struct IdMinter {
    rng: PhiloxStream,
    used_accounts: HashSet<u64>,
    used_banks: HashSet<u32>,
}

impl IdMinter {
    /// Creates a new [`IdMinter`] keyed under [`RngDomain::IdMint`].
    #[must_use]
    pub fn new(master_seed: u64, substream_id: u64) -> Self {
        Self {
            rng: PhiloxStream::from_domain(master_seed, RngDomain::IdMint, substream_id),
            used_accounts: HashSet::new(),
            used_banks: HashSet::new(),
        }
    }

    /// Creates a new [`IdMinter`] with pre-allocated collision-tracking sets.
    #[must_use]
    pub fn with_capacity(
        master_seed: u64,
        substream_id: u64,
        bank_capacity: usize,
        account_capacity: usize,
    ) -> Self {
        Self {
            rng: PhiloxStream::from_domain(master_seed, RngDomain::IdMint, substream_id),
            used_accounts: HashSet::with_capacity(account_capacity),
            used_banks: HashSet::with_capacity(bank_capacity),
        }
    }

    /// Mints a unique opaque non-zero [`BankId`].
    pub fn mint_bank_id(&mut self) -> BankId {
        loop {
            let raw = self.rng.next_u32();
            if let Ok(id) = BankId::new(raw)
                && self.used_banks.insert(raw)
            {
                return id;
            }
        }
    }

    /// Mints a unique opaque non-zero [`AccountId`].
    pub fn mint_account_id(&mut self) -> AccountId {
        loop {
            let raw = self.rng.next_u64();
            if let Ok(id) = AccountId::new(raw)
                && self.used_accounts.insert(raw)
            {
                return id;
            }
        }
    }
}

/// Synthetic bank entry in [`AccountRegistry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankRecord {
    /// Minted opaque synthetic [`BankId`].
    pub bank_id: BankId,
    /// Internal profile bank slot index used only for model routing (never an original raw ID).
    pub routing_slot: u32,
    /// Number of synthetic accounts assigned to this bank.
    pub account_count: u32,
}

/// Compact per-account runtime history updated during simulation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AccountHistory {
    /// Total outgoing transactions initiated by this account.
    pub tx_out_count: u32,
    /// Total incoming transactions received by this account.
    pub tx_in_count: u32,
    /// Earliest transaction timestamp (UTC epoch seconds) involving this account.
    pub first_seen_epoch: Option<i64>,
    /// Latest transaction timestamp (UTC epoch seconds) involving this account.
    pub last_seen_epoch: Option<i64>,
    /// Running sum of sent amounts in minor units (`i128` avoids overflow).
    pub total_sent_minor: i128,
    /// Running sum of received amounts in minor units (`i128` avoids overflow).
    pub total_received_minor: i128,
    /// Bounded set of distinct counterparty dense slot indices (`<= MAX_HISTORY_COUNTERPARTIES`).
    pub counterparties: Vec<u32>,
    /// Exact count of distinct counterparties observed (continues incrementing past the 64-entry cap).
    pub unique_counterparties_seen: u32,
}

impl AccountHistory {
    fn touch_timestamp(&mut self, epoch_secs: i64) {
        self.first_seen_epoch = Some(match self.first_seen_epoch {
            Some(prev) => prev.min(epoch_secs),
            None => epoch_secs,
        });
        self.last_seen_epoch = Some(match self.last_seen_epoch {
            Some(prev) => prev.max(epoch_secs),
            None => epoch_secs,
        });
    }

    fn record_counterparty(&mut self, counterparty_slot: u32) {
        if self.counterparties.contains(&counterparty_slot) {
            return;
        }
        self.unique_counterparties_seen = self.unique_counterparties_seen.saturating_add(1);
        if self.counterparties.len() < MAX_HISTORY_COUNTERPARTIES {
            self.counterparties.push(counterparty_slot);
        }
    }
}

/// Synthetic account record combining static Level-2 attributes and mutable runtime history.
///
/// Formats and currencies are interned as `u16` indices into [`AccountRegistry`] tables
/// to keep per-account memory compact (~88 bytes fixed overhead).
#[derive(Debug, Clone, PartialEq)]
pub struct AccountRecord {
    /// Minted opaque synthetic [`AccountId`].
    pub account_id: AccountId,
    /// Assigned synthetic home [`BankId`].
    pub home_bank: BankId,
    /// Assigned activity class (`0..num_activity_classes`).
    pub activity_class: u8,
    /// Relative event-initiation weight (`0.0` for dormant accounts).
    pub activity_rate: f64,
    /// Interned index into `AccountRegistry::format_interner`.
    pub preferred_format_idx: u16,
    /// Interned index into `AccountRegistry::currency_interner`.
    pub preferred_currency_idx: u16,
    /// `true` if this account is a registered dormant account (`0` normal transactions).
    pub is_dormant: bool,
    /// Mutable per-account transaction history.
    pub history: AccountHistory,
}

/// Combined synthetic bank + account registry with O(1) lookup and deterministic iteration.
#[derive(Debug, Clone)]
pub struct AccountRegistry {
    banks: Vec<BankRecord>,
    bank_index: BTreeMap<u32, u32>,
    accounts: Vec<AccountRecord>,
    account_index: HashMap<u64, u32>,
    format_interner: Vec<PaymentFormat>,
    currency_interner: Vec<CurrencyCode>,
}

impl AccountRegistry {
    /// Builds the synthetic bank and account registry deterministically on a single thread.
    ///
    /// Uses [`RngDomain::IdMint`] for all opaque IDs and [`RngDomain::Behaviour`] for
    /// Level-2 account attributes.
    pub fn build(
        master_seed: u64,
        params: &AccountPopulationParams,
        target_tx_count: u64,
    ) -> Result<Self, GeneratorError> {
        Self::build_with_threads(master_seed, params, target_tx_count, 1)
    }

    /// Builds the synthetic bank and account registry using `num_threads` worker threads
    /// for Level-2 attribute sampling.
    ///
    /// Output is provably byte-identical regardless of `num_threads` because each account
    /// slot derives its own independent [`PhiloxStream`] from `(master_seed, RngDomain::Behaviour, slot)`.
    pub fn build_with_threads(
        master_seed: u64,
        params: &AccountPopulationParams,
        target_tx_count: u64,
        num_threads: usize,
    ) -> Result<Self, GeneratorError> {
        let ratio = (target_tx_count.max(1) as f64) / (params.reference_tx_count.max(1) as f64);
        let active_count = ((params.reference_active_accounts as f64)
            * ratio.powf(params.scaling_exponent))
        .round()
        .max(2.0) as u64;
        let dormant_count = ((active_count as f64) * params.dormant_ratio.max(0.0)).round() as u64;
        let total_accounts_u64 = active_count.saturating_add(dormant_count);
        let total_accounts = usize::try_from(total_accounts_u64).map_err(|_| {
            GeneratorError::InvalidModelData(format!(
                "total account count {total_accounts_u64} exceeds usize"
            ))
        })?;

        // Collect unique profile bank keys in deterministic sorted order.
        let mut profile_bank_keys: Vec<u32> =
            params.bank_table.outcomes.iter().map(|b| b.get()).collect();
        profile_bank_keys.sort_unstable();
        profile_bank_keys.dedup();
        if profile_bank_keys.is_empty() {
            return Err(GeneratorError::InvalidModelData(
                "AccountPopulationParams.bank_table has no banks".to_string(),
            ));
        }

        // Intern formats and currencies deterministically.
        let (format_interner, format_lookup) = intern_formats(&params.format_table.outcomes)?;
        let (currency_interner, currency_lookup) =
            intern_currencies(&params.currency_table.outcomes)?;

        // 1. Mint all opaque BankIds and AccountIds through the single IdMint mechanism.
        let mut minter =
            IdMinter::with_capacity(master_seed, 0, profile_bank_keys.len(), total_accounts);

        let mut profile_to_minted_bank: HashMap<u32, BankId> =
            HashMap::with_capacity(profile_bank_keys.len());
        let mut banks: Vec<BankRecord> = Vec::with_capacity(profile_bank_keys.len());
        for (routing_slot, profile_bank_raw) in profile_bank_keys.into_iter().enumerate() {
            let bank_id = minter.mint_bank_id();
            profile_to_minted_bank.insert(profile_bank_raw, bank_id);
            banks.push(BankRecord {
                bank_id,
                routing_slot: u32::try_from(routing_slot).unwrap_or(u32::MAX),
                account_count: 0,
            });
        }

        let mut minted_account_ids = Vec::with_capacity(total_accounts);
        for _ in 0..total_accounts {
            minted_account_ids.push(minter.mint_account_id());
        }

        // 2. Sample Level-2 attributes per slot using RngDomain::Behaviour (thread-count independent).
        let workers = num_threads.max(1).min(total_accounts.max(1));
        let mut accounts: Vec<AccountRecord> = if workers == 1 {
            sample_account_chunk(
                master_seed,
                0,
                &minted_account_ids,
                active_count,
                params,
                &profile_to_minted_bank,
                &format_lookup,
                &currency_lookup,
            )
        } else {
            let chunk_size = total_accounts.div_ceil(workers);
            let mut combined = Vec::with_capacity(total_accounts);
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(workers);
                for (chunk_idx, id_chunk) in minted_account_ids.chunks(chunk_size).enumerate() {
                    let start_slot = chunk_idx * chunk_size;
                    let bank_map = &profile_to_minted_bank;
                    let fmt_map = &format_lookup;
                    let curr_map = &currency_lookup;
                    handles.push(s.spawn(move || {
                        sample_account_chunk(
                            master_seed,
                            start_slot,
                            id_chunk,
                            active_count,
                            params,
                            bank_map,
                            fmt_map,
                            curr_map,
                        )
                    }));
                }
                for h in handles {
                    if let Ok(part) = h.join() {
                        combined.extend(part);
                    }
                }
            });
            combined
        };

        // 3. Sort canonically by opaque BankId / AccountId for deterministic iteration & lookup.
        banks.sort_by_key(|b| b.bank_id.get());
        let mut bank_index = BTreeMap::new();
        for (slot, b) in banks.iter().enumerate() {
            bank_index.insert(b.bank_id.get(), u32::try_from(slot).unwrap_or(u32::MAX));
        }

        accounts.sort_by_key(|a| a.account_id.get());
        let mut account_index = HashMap::with_capacity(accounts.len());
        for (slot, acc) in accounts.iter().enumerate() {
            account_index.insert(
                acc.account_id.get(),
                u32::try_from(slot).unwrap_or(u32::MAX),
            );
            if let Some(&bank_slot) = bank_index.get(&acc.home_bank.get())
                && let Some(bank) = banks.get_mut(bank_slot as usize)
            {
                bank.account_count = bank.account_count.saturating_add(1);
            }
        }

        Ok(Self {
            banks,
            bank_index,
            accounts,
            account_index,
            format_interner,
            currency_interner,
        })
    }

    /// Returns the total number of synthetic accounts (active + dormant).
    #[must_use]
    pub fn account_count(&self) -> usize {
        self.accounts.len()
    }

    /// Returns the total number of synthetic banks.
    #[must_use]
    pub fn bank_count(&self) -> usize {
        self.banks.len()
    }

    /// O(1) lookup of an [`AccountRecord`] by synthetic [`AccountId`].
    #[must_use]
    pub fn get_account(&self, id: AccountId) -> Option<&AccountRecord> {
        let &slot = self.account_index.get(&id.get())?;
        self.accounts.get(slot as usize)
    }

    /// O(1) mutable lookup of an [`AccountRecord`] by synthetic [`AccountId`].
    #[must_use]
    pub fn get_account_mut(&mut self, id: AccountId) -> Option<&mut AccountRecord> {
        let &slot = self.account_index.get(&id.get())?;
        self.accounts.get_mut(slot as usize)
    }

    /// O(log B) lookup of a [`BankRecord`] by synthetic [`BankId`].
    #[must_use]
    pub fn get_bank(&self, id: BankId) -> Option<&BankRecord> {
        let &slot = self.bank_index.get(&id.get())?;
        self.banks.get(slot as usize)
    }

    /// Resolves an interned `preferred_format_idx` back to its [`PaymentFormat`].
    #[must_use]
    pub fn format_of(&self, record: &AccountRecord) -> Option<&PaymentFormat> {
        self.format_interner
            .get(usize::from(record.preferred_format_idx))
    }

    /// Resolves an interned `preferred_currency_idx` back to its [`CurrencyCode`].
    #[must_use]
    pub fn currency_of(&self, record: &AccountRecord) -> Option<&CurrencyCode> {
        self.currency_interner
            .get(usize::from(record.preferred_currency_idx))
    }

    /// Iterates over all accounts in deterministic ascending [`AccountId`] order.
    pub fn iter_accounts(&self) -> std::slice::Iter<'_, AccountRecord> {
        self.accounts.iter()
    }

    /// Iterates over all banks in deterministic ascending [`BankId`] order.
    pub fn iter_banks(&self) -> std::slice::Iter<'_, BankRecord> {
        self.banks.iter()
    }

    /// Updates per-account runtime history for a simulated transaction.
    pub fn record_transaction(
        &mut self,
        src: AccountId,
        dst: AccountId,
        timestamp_epoch: i64,
        sent_minor: i64,
        recv_minor: i64,
    ) {
        let src_slot = self.account_index.get(&src.get()).copied();
        let dst_slot = self.account_index.get(&dst.get()).copied();

        if let Some(s_idx) = src_slot
            && let Some(acc) = self.accounts.get_mut(s_idx as usize)
        {
            acc.history.tx_out_count = acc.history.tx_out_count.saturating_add(1);
            acc.history.total_sent_minor = acc
                .history
                .total_sent_minor
                .saturating_add(i128::from(sent_minor));
            acc.history.touch_timestamp(timestamp_epoch);
            if let Some(d_idx) = dst_slot {
                acc.history.record_counterparty(d_idx);
            }
        }

        if let Some(d_idx) = dst_slot
            && let Some(acc) = self.accounts.get_mut(d_idx as usize)
        {
            acc.history.tx_in_count = acc.history.tx_in_count.saturating_add(1);
            acc.history.total_received_minor = acc
                .history
                .total_received_minor
                .saturating_add(i128::from(recv_minor));
            acc.history.touch_timestamp(timestamp_epoch);
            if let Some(s_idx) = src_slot {
                acc.history.record_counterparty(s_idx);
            }
        }
    }

    /// Returns a zero-copy read-only [`RegistryView`] for validators.
    #[must_use]
    pub const fn view(&self) -> RegistryView<'_> {
        RegistryView { registry: self }
    }

    /// Computes a canonical SHA-256 hex fingerprint over all banks and accounts
    /// in deterministic sorted order for cross-run / cross-thread-count verification.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update((self.banks.len() as u64).to_le_bytes());
        for b in &self.banks {
            hasher.update(b.bank_id.get().to_le_bytes());
            hasher.update(b.routing_slot.to_le_bytes());
            hasher.update(b.account_count.to_le_bytes());
        }
        hasher.update((self.accounts.len() as u64).to_le_bytes());
        for a in &self.accounts {
            hasher.update(a.account_id.get().to_le_bytes());
            hasher.update(a.home_bank.get().to_le_bytes());
            hasher.update([a.activity_class, u8::from(a.is_dormant)]);
            hasher.update(a.activity_rate.to_bits().to_le_bytes());
            hasher.update(a.preferred_format_idx.to_le_bytes());
            hasher.update(a.preferred_currency_idx.to_le_bytes());
        }
        bytes_to_hex(&hasher.finalize())
    }
}

/// Zero-copy read-only validation facade over [`AccountRegistry`].
#[derive(Debug, Clone, Copy)]
pub struct RegistryView<'a> {
    registry: &'a AccountRegistry,
}

impl<'a> RegistryView<'a> {
    /// Returns `true` if `id` is a registered synthetic account.
    #[must_use]
    pub fn contains_account(&self, id: AccountId) -> bool {
        self.registry.account_index.contains_key(&id.get())
    }

    /// Returns `true` if `id` is a registered synthetic bank.
    #[must_use]
    pub fn contains_bank(&self, id: BankId) -> bool {
        self.registry.bank_index.contains_key(&id.get())
    }

    /// Read-only account lookup.
    #[must_use]
    pub fn account(&self, id: AccountId) -> Option<&'a AccountRecord> {
        self.registry.get_account(id)
    }

    /// Read-only bank lookup.
    #[must_use]
    pub fn bank(&self, id: BankId) -> Option<&'a BankRecord> {
        self.registry.get_bank(id)
    }

    /// Total registered accounts.
    #[must_use]
    pub fn account_count(&self) -> usize {
        self.registry.account_count()
    }

    /// Total registered banks.
    #[must_use]
    pub fn bank_count(&self) -> usize {
        self.registry.bank_count()
    }

    /// Deterministic iteration over all accounts.
    pub fn iter_accounts(&self) -> std::slice::Iter<'a, AccountRecord> {
        self.registry.iter_accounts()
    }
}

#[allow(clippy::too_many_arguments)]
fn sample_account_chunk(
    master_seed: u64,
    start_slot: usize,
    id_chunk: &[AccountId],
    active_count: u64,
    params: &AccountPopulationParams,
    profile_to_minted_bank: &HashMap<u32, BankId>,
    format_lookup: &HashMap<String, u16>,
    currency_lookup: &HashMap<String, u16>,
) -> Vec<AccountRecord> {
    let fallback_bank = profile_to_minted_bank
        .values()
        .next()
        .copied()
        .unwrap_or_else(|| BankId::new(1).unwrap_or_else(|_| unreachable!()));

    let mut out = Vec::with_capacity(id_chunk.len());
    for (offset, &account_id) in id_chunk.iter().enumerate() {
        let slot = (start_slot + offset) as u64;
        let is_dormant = slot >= active_count;
        let mut rng = PhiloxStream::from_domain(master_seed, RngDomain::Behaviour, slot);

        let activity_class = if is_dormant {
            0
        } else {
            *params.class_table.sample(&mut rng)
        };

        let activity_rate = if is_dormant {
            0.0
        } else if let Some(spec) = params.class_specs.get(usize::from(activity_class)) {
            let lo = (spec.min_count as f64).ln();
            let hi = (spec.max_count as f64).ln();
            if hi > lo {
                (lo + rng.next_f64() * (hi - lo)).exp()
            } else {
                spec.mean_count.max(1.0)
            }
        } else {
            1.0
        };

        let profile_bank = params.bank_table.sample(&mut rng).get();
        let home_bank = profile_to_minted_bank
            .get(&profile_bank)
            .copied()
            .unwrap_or(fallback_bank);

        let fmt = params.format_table.sample(&mut rng);
        let preferred_format_idx = format_lookup.get(fmt.as_str()).copied().unwrap_or(0);

        let curr = params.currency_table.sample(&mut rng);
        let preferred_currency_idx = currency_lookup.get(curr.as_str()).copied().unwrap_or(0);

        out.push(AccountRecord {
            account_id,
            home_bank,
            activity_class,
            activity_rate,
            preferred_format_idx,
            preferred_currency_idx,
            is_dormant,
            history: AccountHistory::default(),
        });
    }
    out
}

fn intern_formats(
    formats: &[PaymentFormat],
) -> Result<(Vec<PaymentFormat>, HashMap<String, u16>), GeneratorError> {
    let mut unique: BTreeMap<String, PaymentFormat> = BTreeMap::new();
    for f in formats {
        unique.insert(f.as_str().to_string(), f.clone());
    }
    if unique.is_empty() || unique.len() > usize::from(u16::MAX) {
        return Err(GeneratorError::InvalidModelData(
            "invalid payment format interner size".to_string(),
        ));
    }
    let mut table = Vec::with_capacity(unique.len());
    let mut lookup = HashMap::with_capacity(unique.len());
    for (idx, (k, v)) in unique.into_iter().enumerate() {
        let idx_u16 = u16::try_from(idx).unwrap_or(u16::MAX);
        lookup.insert(k, idx_u16);
        table.push(v);
    }
    Ok((table, lookup))
}

fn intern_currencies(
    currencies: &[CurrencyCode],
) -> Result<(Vec<CurrencyCode>, HashMap<String, u16>), GeneratorError> {
    let mut unique: BTreeMap<String, CurrencyCode> = BTreeMap::new();
    for c in currencies {
        unique.insert(c.as_str().to_string(), c.clone());
    }
    if unique.is_empty() || unique.len() > usize::from(u16::MAX) {
        return Err(GeneratorError::InvalidModelData(
            "invalid currency interner size".to_string(),
        ));
    }
    let mut table = Vec::with_capacity(unique.len());
    let mut lookup = HashMap::with_capacity(unique.len());
    for (idx, (k, v)) in unique.into_iter().enumerate() {
        let idx_u16 = u16::try_from(idx).unwrap_or(u16::MAX);
        lookup.insert(k, idx_u16);
        table.push(v);
    }
    Ok((table, lookup))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::account::ClassRateSpec;
    use crate::models::categorical::AliasTable;

    fn sample_params(ref_tx: u64, ref_active: u64, dormant_ratio: f64) -> AccountPopulationParams {
        AccountPopulationParams {
            reference_tx_count: ref_tx,
            reference_active_accounts: ref_active,
            scaling_exponent: 0.85,
            dormant_ratio,
            class_table: AliasTable::from_weighted(vec![(0_u8, 0.50), (1_u8, 0.30), (2_u8, 0.20)])
                .unwrap(),
            class_specs: vec![
                ClassRateSpec {
                    class_id: 0,
                    min_count: 1,
                    max_count: 3,
                    mean_count: 2.0,
                },
                ClassRateSpec {
                    class_id: 1,
                    min_count: 4,
                    max_count: 15,
                    mean_count: 8.0,
                },
                ClassRateSpec {
                    class_id: 2,
                    min_count: 16,
                    max_count: 100,
                    mean_count: 40.0,
                },
            ],
            bank_table: AliasTable::from_weighted(vec![
                (BankId::new(10).unwrap(), 0.5),
                (BankId::new(20).unwrap(), 0.3),
                (BankId::new(30).unwrap(), 0.2),
            ])
            .unwrap(),
            format_table: AliasTable::from_weighted(vec![
                (PaymentFormat::new("ACH").unwrap(), 0.6),
                (PaymentFormat::new("Wire").unwrap(), 0.4),
            ])
            .unwrap(),
            currency_table: AliasTable::from_weighted(vec![
                (CurrencyCode::new("USD").unwrap(), 0.7),
                (CurrencyCode::new("EUR").unwrap(), 0.3),
            ])
            .unwrap(),
        }
    }

    fn domain_hash_id(raw_str: &str) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"orig:");
        h.update(raw_str.as_bytes());
        h.finalize().into()
    }

    #[test]
    fn minted_ids_are_unique_and_dormancy_is_interleaved_not_clustered() {
        let params = sample_params(10_000, 1_000, 0.05);
        let reg = AccountRegistry::build(0x5759_5802, &params, 10_000).unwrap();

        assert_eq!(reg.account_count(), 1_050);
        assert_eq!(reg.bank_count(), 3);

        // Verify strict uniqueness and ascending canonical iteration order
        let mut prev_id = 0_u64;
        let mut dormant_positions = Vec::new();
        for (pos, acc) in reg.iter_accounts().enumerate() {
            assert!(acc.account_id.get() > prev_id);
            prev_id = acc.account_id.get();
            if acc.is_dormant {
                dormant_positions.push(pos);
                assert_eq!(acc.activity_rate, 0.0);
            } else {
                assert!(acc.activity_rate > 0.0);
            }
        }

        // Dormant accounts must be distributed across the opaque ID space, not clustered at tail
        assert_eq!(dormant_positions.len(), 50);
        let first_half_dormant = dormant_positions.iter().filter(|&&p| p < 525).count();
        assert!(
            first_half_dormant > 10 && first_half_dormant < 40,
            "expected dormant accounts interleaved across ID space, got {first_half_dormant}/50 in first half"
        );
    }

    /// Verifies zero collision against original dataset IDs using one-way SHA-256 hashes.
    ///
    /// Comparing `SHA-256("orig:" || raw_id)` against `SHA-256("orig:" || synthetic_id)`
    /// lets us audit non-collision at profile/test time without ever persisting raw original
    /// identifiers in the profile or exported registry (`D14`).
    #[test]
    fn synthetic_ids_do_not_collide_with_original_id_hashes() {
        let original_hashes: HashSet<[u8; 32]> = (1..=5_000_u64)
            .map(|i| domain_hash_id(&format!("8000{i:06X}")))
            .chain((1..=1_000_u64).map(|i| domain_hash_id(&i.to_string())))
            .collect();

        let params = sample_params(50_000, 5_000, 0.01);
        let reg = AccountRegistry::build(0x5759_5802, &params, 50_000).unwrap();

        for acc in reg.iter_accounts() {
            let synth_hash = domain_hash_id(&acc.account_id.get().to_string());
            assert!(!original_hashes.contains(&synth_hash));
            let formatted_hash = domain_hash_id(&acc.account_id.to_string());
            assert!(!original_hashes.contains(&formatted_hash));
        }
    }

    #[test]
    fn registry_build_is_deterministic_across_runs_and_thread_counts() {
        let params = sample_params(20_000, 4_000, 0.02);

        let reg_1a = AccountRegistry::build_with_threads(42, &params, 20_000, 1).unwrap();
        let reg_1b = AccountRegistry::build_with_threads(42, &params, 20_000, 1).unwrap();
        let reg_4t = AccountRegistry::build_with_threads(42, &params, 20_000, 4).unwrap();
        let reg_8t = AccountRegistry::build_with_threads(42, &params, 20_000, 8).unwrap();
        let reg_other = AccountRegistry::build_with_threads(43, &params, 20_000, 1).unwrap();

        let fp_1a = reg_1a.fingerprint();
        assert_eq!(fp_1a, reg_1b.fingerprint());
        assert_eq!(fp_1a, reg_4t.fingerprint());
        assert_eq!(fp_1a, reg_8t.fingerprint());
        assert_ne!(fp_1a, reg_other.fingerprint());
    }

    #[test]
    fn history_updates_and_registry_view_contract() {
        let params = sample_params(1_000, 100, 0.0);
        let mut reg = AccountRegistry::build(77, &params, 1_000).unwrap();

        let ids: Vec<AccountId> = reg.iter_accounts().take(3).map(|a| a.account_id).collect();
        let (a0, a1, a2) = (ids[0], ids[1], ids[2]);

        reg.record_transaction(a0, a1, 1_700_000_060, 10_000, 10_000);
        reg.record_transaction(a0, a1, 1_700_000_120, 5_000, 5_000);
        reg.record_transaction(a0, a2, 1_700_000_180, 2_500, 2_500);

        let view = reg.view();
        assert_eq!(view.account_count(), 100);
        assert_eq!(view.bank_count(), 3);
        assert!(view.contains_account(a0));
        assert!(!view.contains_account(AccountId::new(1).unwrap()));

        let rec0 = view.account(a0).unwrap();
        assert_eq!(rec0.history.tx_out_count, 3);
        assert_eq!(rec0.history.tx_in_count, 0);
        assert_eq!(rec0.history.total_sent_minor, 17_500);
        assert_eq!(rec0.history.first_seen_epoch, Some(1_700_000_060));
        assert_eq!(rec0.history.last_seen_epoch, Some(1_700_000_180));
        assert_eq!(rec0.history.unique_counterparties_seen, 2);

        let rec1 = view.account(a1).unwrap();
        assert_eq!(rec1.history.tx_in_count, 2);
        assert_eq!(rec1.history.total_received_minor, 15_000);
        assert_eq!(rec1.history.unique_counterparties_seen, 1);
    }

    #[test]
    fn reference_scale_population_builds_cleanly_and_deterministically() {
        // HI-Small reference scale: 515,011 active + 3,501 dormant = 518,512 accounts
        let dormant_ratio = 3_501.0 / 515_011.0;
        let params = sample_params(5_073_168, 515_011, dormant_ratio);

        let reg_a =
            AccountRegistry::build_with_threads(0x5759_5802, &params, 5_073_168, 4).unwrap();
        let reg_b =
            AccountRegistry::build_with_threads(0x5759_5802, &params, 5_073_168, 1).unwrap();

        assert_eq!(reg_a.account_count(), 518_512);
        assert_eq!(reg_a.fingerprint(), reg_b.fingerprint());
    }
}
