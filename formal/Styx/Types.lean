/-!
# STYX PROTOCOL — Core Formal Types

Mirrors `styx-core` (`ids`, `money`, `time`, `format`, `RegistryView`) using core Lean 4 only.
-/

namespace Styx

/-- Simulation-scoped monotone transaction identifier (`>= 1`). -/
structure TransactionId where
  val : Nat
  deriving Repr, DecidableEq

/-- Opaque synthetic account identifier (`>= 1`). -/
structure AccountId where
  val : Nat
  deriving Repr, DecidableEq

/-- Opaque synthetic bank identifier (`>= 1`). -/
structure BankId where
  val : Nat
  deriving Repr, DecidableEq

/-- Research-only scenario identifier (`>= 1`). Never referenced in `Transaction`. -/
structure ScenarioId where
  val : Nat
  deriving Repr, DecidableEq

/-- Native timestamp resolution of a dataset or simulation. -/
inductive TimeResolution where
  | minute
  | second
  deriving Repr, DecidableEq

def TimeResolution.seconds : TimeResolution → Int
  | .minute => 60
  | .second => 1

/-- Minimum allowed simulated timestamp (`1970-01-01T00:00:00Z`). -/
def MIN_EPOCH_SECS : Int := 0

/-- Maximum allowed simulated timestamp (`2100-01-01T00:00:00Z`). -/
def MAX_EPOCH_SECS : Int := 4102444800

/-- Naive UTC simulated timestamp stored as integer epoch seconds. -/
structure SimTimestamp where
  epochSecs : Int
  deriving Repr, DecidableEq

/-- Validated currency code (e.g., `"USD"`, `"BTC"`). -/
structure CurrencyCode where
  code : String
  deriving Repr, DecidableEq

/-- Currency metadata registered in a currency table. -/
structure Currency where
  code : CurrencyCode
  exponent : Nat
  deriving Repr, DecidableEq

/-- Data-driven payment format code (no hardcoded dataset enum). -/
structure PaymentFormat where
  name : String
  deriving Repr, DecidableEq

/-- Signed 64-bit integer bounds matching Rust `i64`. -/
def I64_MIN : Int := -9223372036854775808
def I64_MAX : Int :=  9223372036854775807

/-- Exact monetary value stored as integer minor units plus currency. -/
structure Money where
  minorUnits : Int
  currency : CurrencyCode
  deriving Repr, DecidableEq

/-- Overflow-checked addition requiring identical currencies and `i64` bounds. -/
def Money.checkedAdd (a b : Money) : Option Money :=
  if a.currency = b.currency then
    let s := a.minorUnits + b.minorUnits
    if I64_MIN ≤ s ∧ s ≤ I64_MAX then
      some { minorUnits := s, currency := a.currency }
    else
      none
  else
    none

/-- Typed value allowed inside optional dataset-specific extension maps. -/
inductive ExtensionValue where
  | str (v : String)
  | int (v : Int)
  | bool (v : Bool)
  deriving Repr, DecidableEq

/-- Deterministic list-backed extension map. -/
abbrev ExtensionMap := List (String × ExtensionValue)

/-- Reserved truth keys forbidden in `Transaction.extensions` (`INV-T8`). -/
def RESERVED_TRUTH_KEYS : List String :=
  ["is_fraud", "is_laundering", "typology_id", "scenario_id", "generation_source"]

/-- Read-only view over simulation registries and tables used by pure validators. -/
structure RegistryView where
  hasBank : BankId → Bool
  hasAccount : AccountId → Bool
  hasCurrency : CurrencyCode → Bool
  hasPaymentFormat : PaymentFormat → Bool
  timeResolution : TimeResolution
  numActivityClasses : Nat

end Styx