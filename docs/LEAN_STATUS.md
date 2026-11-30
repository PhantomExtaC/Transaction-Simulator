# STYX PROTOCOL — Lean 4 Formalization Status

- **Toolchain:** `leanprover/lean4:v4.36.0` (core Lean 4 only; no Mathlib)
- **`sorry` count:** **0**

## Formalized Modules (Phase 2 — `P2.3`)

| Module | Contents | Status | `sorry` |
|---|---|---|---|
| `Styx/Types.lean` | Opaque IDs, `TimeResolution`, `SimTimestamp`, `Currency`, `PaymentFormat`, `Money` + `checkedAdd`, `ExtensionMap`, `RegistryView` | Complete | 0 |
| `Styx/Transaction.lean` | Model-visible `Transaction` (zero truth fields), `isSameBank`, `isSelfTransfer` | Complete | 0 |
| `Styx/Account.lean` | `Bank`, `Account` | Complete | 0 |
| `Styx/Invariants.lean` | `INV-T1..T8` (`Bool` + `Prop` + `iff`), `INV-A1..A8` (`Bool` + `Prop` + `iff`), `mkValidated_sound`, `money_checkedAdd_safe`, `money_checkedAdd_nonneg` | Complete | 0 |

## Planned (Phase 13 & 14)
- `Styx/Stream.lean` (`INV-S1..S5`)
- `Styx/Distribution.lean`, `Styx/Generator.lean`, `Styx/Fraud.lean`, `Styx/Typology.lean`
- `lake exe styx-conform` JSON fixture conformance checker