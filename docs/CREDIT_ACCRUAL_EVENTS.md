# Farming Pool Credit Accrual Formula & Events (#768)

## Formula

```text
accrued_credits = (staked_amount * daily_rate * elapsed_seconds * multiplier_bps)
                  / (86_400 * 10_000)
```

- All intermediate products use checked `i128` arithmetic.
- `emergency_withdraw` emits `banked_credits` alongside `principal_withdrawn` (#769) so indexers reconcile credit state without re-querying storage.
