-- A call's body and headers, sealed (a KMS envelope bound to the team and
-- the webhook) instead of kept in raw_body and input_headers, which are no
-- longer written. Dropped, like them, once the run read it.
ALTER TABLE worker_webhook_deliveries ADD COLUMN sealed_payload BYTEA;
