# Vesting Wallet `initialize` Front-Run Mitigation (#799)

Deployers should invoke `initialize()` atomically via a factory or constructor
(`__constructor`) rather than leaving an uninitialized vesting-wallet contract
live across ledgers, preventing third-party front-running of initial parameters.
