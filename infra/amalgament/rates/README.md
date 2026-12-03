# Model rates

Each operator publishes their own rates. A rate file says what one model costs
from its provider, per token, and for how long that price holds. Funded AI
calls are priced from the published rate for their model; a model with no
current rate is not offered.

`example-model.json` shows the format with made-up prices. Copy it once per
model you serve, fill in your provider's real prices (pico-USD per token, so
$1 per million tokens is 1000000) and a new UUIDv7 `version`, then publish it
with `ai-billing publish-rate --file <file>` (see `crates/ai_billing`).
Publications are immutable: to change a price, publish a new file with a later
`effectiveAt`.
