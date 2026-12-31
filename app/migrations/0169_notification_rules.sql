-- When a channel is told and about whom (the notify module owns both): rules beside the events
-- and kinds a channel has, and what waits for the end of its quiet hours or for its daily message.
ALTER TABLE notification_channels
    -- {libraries, people, quiet: {from, to}, daily, problemsNow}: none of it, told at once.
    ADD COLUMN rules jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(rules) = 'object');

CREATE TABLE notification_held (
    channel_id bigint NOT NULL REFERENCES notification_channels (id) ON DELETE CASCADE,
    event_id   bigint NOT NULL,
    event      text NOT NULL,
    -- What the message is made from, as a delivery keeps it.
    notice     jsonb NOT NULL,
    held_at    timestamptz NOT NULL DEFAULT now(),
    -- When it goes. NULL: the rules changed, so it is reckoned again.
    due_at     timestamptz,
    PRIMARY KEY (channel_id, event_id)
);
CREATE INDEX notification_held_due ON notification_held (due_at);
