import Styx.Types

/-!
# STYX PROTOCOL — Canonical Transaction (Model-Visible Features Only)

Mirrors `styx_core::transaction::Transaction`. No ground-truth fields exist here (D05).
-/

namespace Styx

/-- Model-visible canonical financial transaction (two-leg amounts, opaque synthetic IDs). -/
structure Transaction where
  transactionId : TransactionId
  timestamp : SimTimestamp
  sourceBank : BankId
  sourceAccount : AccountId
  destinationBank : BankId
  destinationAccount : AccountId
  amountSent : Money
  amountReceived : Money
  paymentFormat : PaymentFormat
  extensions : Option ExtensionMap := none
  deriving Repr, DecidableEq

/-- Derived attribute: `true` if source and destination banks are identical. -/
def Transaction.isSameBank (tx : Transaction) : Bool :=
  tx.sourceBank == tx.destinationBank

/-- Derived attribute: `true` if source and destination accounts are identical. -/
def Transaction.isSelfTransfer (tx : Transaction) : Bool :=
  tx.sourceAccount == tx.destinationAccount

end Styx