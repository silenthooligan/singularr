-- An open key holds until its act is confirmed, failed or cancelled: through `sent` too. A
-- second grab of a release while the first is not confirmed is that act. So is a second forced
-- import. An action whose service refuses a repeat itself gives its key up at its 2xx: the
-- bridge's send. The sends of B10a in `sent` give theirs up here.
UPDATE acts SET open_key = NULL WHERE action = 'send' AND state = 'sent';
DROP INDEX acts_open_key;
CREATE UNIQUE INDEX acts_open_key ON acts (open_key)
    WHERE open_key IS NOT NULL AND state IN ('pending', 'sending', 'sent', 'unknown');
-- A grab of a release confirmed within the last day answers for it: its act is found by its open
-- key among the confirmed acts.
CREATE INDEX acts_confirmed_key ON acts (open_key, settled_at)
    WHERE open_key IS NOT NULL AND state = 'confirmed';
-- The sweep looks for open acts no job of their own will move: pending, sending or sent, by when
-- they last changed.
CREATE INDEX acts_open_unchanged ON acts (updated_at)
    WHERE state IN ('pending', 'sending', 'sent');

-- The kind of integration an act is for: `bridge`, `manager`. The outbox finds the delivery of
-- an act by its kind and its action: a manager's `remove` and a download client's `remove` are
-- two deliveries. The kind is the act's own: an act of an integration the configuration no
-- longer lists still meets its delivery. The delivery settles it. The acts before this are the
-- bridge's sends and the managers' acts.
ALTER TABLE acts ADD COLUMN kind text;
UPDATE acts SET kind = CASE WHEN action = 'send' THEN 'bridge' ELSE 'manager' END;
ALTER TABLE acts ALTER COLUMN kind SET NOT NULL;
