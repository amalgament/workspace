-- Why a scheduled send was refused before delivery, shown to the person
-- (crates/email, services/email_service). Set when delivery is refused for a
-- reason the person must act on, such as a recipient who may not be
-- contacted (crm's do-not-contact gate); cleared when the send is
-- rescheduled. Nullable, so adding it rewrites nothing.
SET LOCAL lock_timeout = '2s';
ALTER TABLE email_scheduled_messages ADD COLUMN delivery_refusal TEXT;
