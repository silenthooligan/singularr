-- Who set each notification channel's destination, as the journal names them: the owner signed
-- in (`user:`) or a key. A destination on the installation's own network is sent to only when
-- the owner set it. A channel saved before takes it from the journal: the actor of its newest
-- add, or of its newest change that moved the destination (its host, port, security, server or
-- address; for a key, also its user, sender, recipients, topic or chat, or a secret it gave). When
-- the journal says nothing, its last writer.
ALTER TABLE notification_channels ADD COLUMN destination_by text;
UPDATE notification_channels c SET destination_by = COALESCE((
    SELECT e.actor FROM events e
    WHERE e.subject_type = 'notification_channel' AND e.subject_id = c.id::text
      AND (e.kind = 'notification_channel_added'
           OR (e.kind = 'notification_channel_changed'
               AND ((e.body -> 'changed') ?| ARRAY['settings.host', 'settings.port',
                        'settings.security', 'settings.server', 'secret.url']
                    OR (e.actor NOT LIKE 'user:%'
                        AND (e.body -> 'changed') ?| ARRAY['settings.user', 'settings.from',
                            'settings.to', 'settings.topic', 'settings.chat', 'secret.secret',
                            'secret.signingSecret', 'secret.password', 'secret.token',
                            'secret.user']))))
    ORDER BY e.id DESC LIMIT 1), c.updated_by);
ALTER TABLE notification_channels ALTER COLUMN destination_by SET NOT NULL;
