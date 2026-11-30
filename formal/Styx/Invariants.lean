import Styx.Types
import Styx.Transaction
import Styx.Account

/-!
# STYX PROTOCOL — Structural Invariants (`INV-T1..T8`, `INV-A1..A8`) & Core Theorems

Each invariant from `docs/SCHEMA.md` is defined as both:
1. An executable `Bool` predicate (`inv*_b`), and
2. A logical `Prop` specification (`Inv*`),
linked by a soundness-and-completeness theorem (`inv*_iff`).
-/

namespace Styx

/-! ## Transaction Invariants (`INV-T1`..`INV-T8`) -/

/-- `INV-T1` (Valid Transaction ID): `tx.transactionId.val >= 1`. -/
def invT1_b (tx : Transaction) : Bool := decide (tx.transactionId.val ≥ 1)
def InvT1 (tx : Transaction) : Prop := tx.transactionId.val ≥ 1
theorem invT1_iff (tx : Transaction) : invT1_b tx = true ↔ InvT1 tx := by
  simp [invT1_b, InvT1]

/-- `INV-T2` (Valid Timestamp & Resolution Alignment). -/
def invT2_b (reg : RegistryView) (tx : Transaction) : Bool :=
  decide (MIN_EPOCH_SECS ≤ tx.timestamp.epochSecs ∧
          tx.timestamp.epochSecs ≤ MAX_EPOCH_SECS ∧
          tx.timestamp.epochSecs % reg.timeResolution.seconds = 0)
def InvT2 (reg : RegistryView) (tx : Transaction) : Prop :=
  MIN_EPOCH_SECS ≤ tx.timestamp.epochSecs ∧
  tx.timestamp.epochSecs ≤ MAX_EPOCH_SECS ∧
  tx.timestamp.epochSecs % reg.timeResolution.seconds = 0
theorem invT2_iff (reg : RegistryView) (tx : Transaction) :
    invT2_b reg tx = true ↔ InvT2 reg tx := by
  simp [invT2_b, InvT2]

/-- `INV-T3` (Non-Negative Leg Amounts). -/
def invT3_b (tx : Transaction) : Bool :=
  decide (tx.amountSent.minorUnits ≥ 0 ∧ tx.amountReceived.minorUnits ≥ 0)
def InvT3 (tx : Transaction) : Prop :=
  tx.amountSent.minorUnits ≥ 0 ∧ tx.amountReceived.minorUnits ≥ 0
theorem invT3_iff (tx : Transaction) : invT3_b tx = true ↔ InvT3 tx := by
  simp [invT3_b, InvT3]

/-- `INV-T4` (Registered Currencies). -/
def invT4_b (reg : RegistryView) (tx : Transaction) : Bool :=
  reg.hasCurrency tx.amountSent.currency && reg.hasCurrency tx.amountReceived.currency
def InvT4 (reg : RegistryView) (tx : Transaction) : Prop :=
  reg.hasCurrency tx.amountSent.currency = true ∧ reg.hasCurrency tx.amountReceived.currency = true
theorem invT4_iff (reg : RegistryView) (tx : Transaction) :
    invT4_b reg tx = true ↔ InvT4 reg tx := by
  simp [invT4_b, InvT4]

/-- `INV-T5` (Registered Payment Format). -/
def invT5_b (reg : RegistryView) (tx : Transaction) : Bool :=
  reg.hasPaymentFormat tx.paymentFormat
def InvT5 (reg : RegistryView) (tx : Transaction) : Prop :=
  reg.hasPaymentFormat tx.paymentFormat = true
theorem invT5_iff (reg : RegistryView) (tx : Transaction) :
    invT5_b reg tx = true ↔ InvT5 reg tx := Iff.rfl

/-- `INV-T6` (Resolvable Banks). -/
def invT6_b (reg : RegistryView) (tx : Transaction) : Bool :=
  reg.hasBank tx.sourceBank && reg.hasBank tx.destinationBank
def InvT6 (reg : RegistryView) (tx : Transaction) : Prop :=
  reg.hasBank tx.sourceBank = true ∧ reg.hasBank tx.destinationBank = true
theorem invT6_iff (reg : RegistryView) (tx : Transaction) :
    invT6_b reg tx = true ↔ InvT6 reg tx := by
  simp [invT6_b, InvT6]

/-- `INV-T7` (Resolvable Accounts). -/
def invT7_b (reg : RegistryView) (tx : Transaction) : Bool :=
  reg.hasAccount tx.sourceAccount && reg.hasAccount tx.destinationAccount
def InvT7 (reg : RegistryView) (tx : Transaction) : Prop :=
  reg.hasAccount tx.sourceAccount = true ∧ reg.hasAccount tx.destinationAccount = true
theorem invT7_iff (reg : RegistryView) (tx : Transaction) :
    invT7_b reg tx = true ↔ InvT7 reg tx := by
  simp [invT7_b, InvT7]

/-- `INV-T8` (No Reserved Truth Keys in Extensions). -/
def invT8_b (tx : Transaction) : Bool :=
  match tx.extensions with
  | none => true
  | some ext => ext.all (fun kv => !(RESERVED_TRUTH_KEYS.contains kv.1.toLower))
def InvT8 (tx : Transaction) : Prop :=
  match tx.extensions with
  | none => True
  | some ext => ∀ kv ∈ ext, RESERVED_TRUTH_KEYS.contains kv.1.toLower = false
theorem invT8_iff (tx : Transaction) : invT8_b tx = true ↔ InvT8 tx := by
  unfold invT8_b InvT8
  cases tx.extensions with
  | none => simp
  | some ext => simp [List.all_eq_true]

/-- Combined executable validity check for `Transaction` (`INV-T1..T8`). -/
def validTransaction_b (reg : RegistryView) (tx : Transaction) : Bool :=
  invT1_b tx && invT2_b reg tx && invT3_b tx && invT4_b reg tx &&
  invT5_b reg tx && invT6_b reg tx && invT7_b reg tx && invT8_b tx

/-- Combined logical validity specification for `Transaction` (`INV-T1..T8`). -/
def ValidTransaction (reg : RegistryView) (tx : Transaction) : Prop :=
  InvT1 tx ∧ InvT2 reg tx ∧ InvT3 tx ∧ InvT4 reg tx ∧
  InvT5 reg tx ∧ InvT6 reg tx ∧ InvT7 reg tx ∧ InvT8 tx

theorem validTransaction_iff (reg : RegistryView) (tx : Transaction) :
    validTransaction_b reg tx = true ↔ ValidTransaction reg tx := by
  unfold validTransaction_b ValidTransaction
  simp [Bool.and_eq_true, invT1_iff, invT2_iff, invT3_iff, invT4_iff,
        invT5_iff, invT6_iff, invT7_iff, invT8_iff, and_assoc]

/-! ## Account Invariants (`INV-A1`..`INV-A8`) -/

/-- `INV-A1` (Valid Account ID). -/
def invA1_b (acc : Account) : Bool := decide (acc.accountId.val ≥ 1)
def InvA1 (acc : Account) : Prop := acc.accountId.val ≥ 1
theorem invA1_iff (acc : Account) : invA1_b acc = true ↔ InvA1 acc := by
  simp [invA1_b, InvA1]

/-- `INV-A2` (Resolvable Home Bank). -/
def invA2_b (reg : RegistryView) (acc : Account) : Bool :=
  decide (acc.homeBank.val ≥ 1) && reg.hasBank acc.homeBank
def InvA2 (reg : RegistryView) (acc : Account) : Prop :=
  acc.homeBank.val ≥ 1 ∧ reg.hasBank acc.homeBank = true
theorem invA2_iff (reg : RegistryView) (acc : Account) :
    invA2_b reg acc = true ↔ InvA2 reg acc := by
  simp [invA2_b, InvA2]

/-- `INV-A3` (Valid Activity Class). -/
def invA3_b (reg : RegistryView) (acc : Account) : Bool :=
  decide (reg.numActivityClasses ≥ 1 ∧ acc.activityClass < reg.numActivityClasses)
def InvA3 (reg : RegistryView) (acc : Account) : Prop :=
  reg.numActivityClasses ≥ 1 ∧ acc.activityClass < reg.numActivityClasses
theorem invA3_iff (reg : RegistryView) (acc : Account) :
    invA3_b reg acc = true ↔ InvA3 reg acc := by
  simp [invA3_b, InvA3]

/-- `INV-A4` (Registered Preferred Format). -/
def invA4_b (reg : RegistryView) (acc : Account) : Bool :=
  reg.hasPaymentFormat acc.preferredFormat
def InvA4 (reg : RegistryView) (acc : Account) : Prop :=
  reg.hasPaymentFormat acc.preferredFormat = true
theorem invA4_iff (reg : RegistryView) (acc : Account) :
    invA4_b reg acc = true ↔ InvA4 reg acc := Iff.rfl

/-- `INV-A5` (Registered Preferred Currency). -/
def invA5_b (reg : RegistryView) (acc : Account) : Bool :=
  reg.hasCurrency acc.preferredCurrency
def InvA5 (reg : RegistryView) (acc : Account) : Prop :=
  reg.hasCurrency acc.preferredCurrency = true
theorem invA5_iff (reg : RegistryView) (acc : Account) :
    invA5_b reg acc = true ↔ InvA5 reg acc := Iff.rfl

/-- `INV-A6` (Valid Activity Rate: finite and `>= 0.0`). -/
def invA6_b (acc : Account) : Bool :=
  !acc.activityRate.isNaN && !acc.activityRate.isInf && acc.activityRate >= 0.0
def InvA6 (acc : Account) : Prop := invA6_b acc = true
theorem invA6_iff (acc : Account) : invA6_b acc = true ↔ InvA6 acc := Iff.rfl

/-- `INV-A7` (Consistent Sighting Bounds). -/
def invA7_b (acc : Account) : Bool :=
  if acc.txOutCount + acc.txInCount == 0 then
    acc.firstSeen.isNone && acc.lastSeen.isNone
  else
    acc.firstSeen.isSome && acc.lastSeen.isSome
def InvA7 (acc : Account) : Prop := invA7_b acc = true
theorem invA7_iff (acc : Account) : invA7_b acc = true ↔ InvA7 acc := Iff.rfl

/-- `INV-A8` (Monotone Sighting Order: `firstSeen <= lastSeen`). -/
def invA8_b (acc : Account) : Bool :=
  match acc.firstSeen, acc.lastSeen with
  | some f, some l => decide (f.epochSecs ≤ l.epochSecs)
  | _, _ => true
def InvA8 (acc : Account) : Prop :=
  match acc.firstSeen, acc.lastSeen with
  | some f, some l => f.epochSecs ≤ l.epochSecs
  | _, _ => True
theorem invA8_iff (acc : Account) : invA8_b acc = true ↔ InvA8 acc := by
  unfold invA8_b InvA8
  cases acc.firstSeen <;> cases acc.lastSeen <;> simp

/-- Combined executable validity check for `Account` (`INV-A1..A8`). -/
def validAccount_b (reg : RegistryView) (acc : Account) : Bool :=
  invA1_b acc && invA2_b reg acc && invA3_b reg acc && invA4_b reg acc &&
  invA5_b reg acc && invA6_b acc && invA7_b acc && invA8_b acc

/-- Combined logical validity specification for `Account` (`INV-A1..A8`). -/
def ValidAccount (reg : RegistryView) (acc : Account) : Prop :=
  InvA1 acc ∧ InvA2 reg acc ∧ InvA3 reg acc ∧ InvA4 reg acc ∧
  InvA5 reg acc ∧ InvA6 acc ∧ InvA7 acc ∧ InvA8 acc

theorem validAccount_iff (reg : RegistryView) (acc : Account) :
    validAccount_b reg acc = true ↔ ValidAccount reg acc := by
  unfold validAccount_b ValidAccount
  simp [Bool.and_eq_true, invA1_iff, invA2_iff, invA3_iff, invA4_iff,
        invA5_iff, invA6_iff, invA7_iff, invA8_iff, and_assoc]

/-! ## First Theorem Batch (Complete Proofs) -/

/-- Validated constructor: returns `some tx` iff `tx` satisfies `INV-T1..T8`. -/
def Transaction.mkValidated (reg : RegistryView) (tx : Transaction) : Option Transaction :=
  if validTransaction_b reg tx then some tx else none

/-- Theorem 1: Any transaction returned by `mkValidated` satisfies `ValidTransaction`. -/
theorem mkValidated_sound (reg : RegistryView) (tx out : Transaction)
    (h : Transaction.mkValidated reg tx = some out) :
    ValidTransaction reg out := by
  unfold Transaction.mkValidated at h
  split at h
  · rename_i hval
    injection h with heq
    subst heq
    exact (validTransaction_iff reg tx).mp hval
  · cases h

/-- Theorem 2: `Money.checkedAdd` is overflow-safe under stated `i64` preconditions. -/
theorem money_checkedAdd_safe (a b : Money)
    (hcurr : a.currency = b.currency)
    (hmin : I64_MIN ≤ a.minorUnits + b.minorUnits)
    (hmax : a.minorUnits + b.minorUnits ≤ I64_MAX) :
    ∃ m, Money.checkedAdd a b = some m ∧
         m.minorUnits = a.minorUnits + b.minorUnits ∧
         I64_MIN ≤ m.minorUnits ∧ m.minorUnits ≤ I64_MAX := by
  refine ⟨{ minorUnits := a.minorUnits + b.minorUnits, currency := a.currency },
          ?_, rfl, hmin, hmax⟩
  unfold Money.checkedAdd
  simp [hcurr, hmin, hmax]

/-- Theorem 3: Adding two non-negative `Money` values within `I64_MAX` yields non-negative `Money`. -/
theorem money_checkedAdd_nonneg (a b : Money)
    (hcurr : a.currency = b.currency)
    (ha : a.minorUnits ≥ 0)
    (hb : b.minorUnits ≥ 0)
    (hmax : a.minorUnits + b.minorUnits ≤ I64_MAX) :
    ∃ m, Money.checkedAdd a b = some m ∧ m.minorUnits ≥ 0 := by
  have hmin : I64_MIN ≤ a.minorUnits + b.minorUnits := by
    unfold I64_MIN
    omega
  obtain ⟨m, hm, hsum, _, _⟩ := money_checkedAdd_safe a b hcurr hmin hmax
  exact ⟨m, hm, by omega⟩

end Styx