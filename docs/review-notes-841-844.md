# Contract review notes: issues #841–#844

## #841 — `set_credit_rate` event

The event carries both the previous and the new credit rate. Tests that
exercise multiple successive changes must assert both fields on every emit,
not only the final state.

## #842 — unlock event vs view consistency

`unlock_assets` emits `credits_earned`; the value must equal the delta of the
position's `total_credits`, and `total_credits` must match
`total_credits_earned(user)`. Tests must cross-check the emitted payload
against both view functions to catch drift between event and calculation paths.

## #843 — zero `daily_rate`

`create_pool` rejects a zero `daily_rate` at the API boundary. Internally a
zero rate is still representable and is used by fixtures to model a pool with
no accrual. This is intentional: the contract does not re-validate values
already validated by the factory, but production calls must use a positive
rate.

## #844 — farming-pool stake delta

The happy-path test for `stake` asserts the exact token balance delta equals
the staked amount, not merely that the balance changed. This catches hidden
fees or double counting in the stake path.
