import Styx.Types

/-!
# STYX PROTOCOL — Canonical Account and Bank Entities

Mirrors `styx_core::account`.
-/

namespace Styx

/-- Synthetic bank entity stored in the simulation registry. -/
structure Bank where
  bankId : BankId
  accountCount : Nat
  deriving Repr, DecidableEq

/-- Synthetic account entity stored in the simulation registry. -/
structure Account where
  accountId : AccountId
  homeBank : BankId
  activityClass : Nat
  preferredFormat : PaymentFormat
  preferredCurrency : CurrencyCode
  activityRate : Float
  txOutCount : Nat
  txInCount : Nat
  firstSeen : Option SimTimestamp := none
  lastSeen : Option SimTimestamp := none

end Styx