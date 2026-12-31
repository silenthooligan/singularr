-- A pre-upgrade worker can claim 'pending' and recover 'sending'. Neither
-- operation is safe for a one-shot manual replay bound to a subscription.
ALTER TABLE notification_deliveries
    DROP CONSTRAINT notification_deliveries_state_check,
    ADD CONSTRAINT notification_deliveries_state_check CHECK (
        state IN ('pending', 'sending', 'sent', 'failed')
        OR (state IN ('replay_pending', 'replay_sending')
            AND NOT test AND event_id IS NOT NULL
            AND notice @> '{"manualReplay":true}'::jsonb)
    );

CREATE INDEX notification_deliveries_replay_due ON notification_deliveries (next_at)
    WHERE state = 'replay_pending';
