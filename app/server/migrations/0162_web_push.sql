-- The installation's signing key for Web Push (VAPID, RFC 8292): one P-256 key, made when it is
-- first asked for. A browser subscribes a device with the public half, so only this installation
-- can send to that device, and a new key would orphan every device: the row is never replaced.
CREATE TABLE push_signing_key (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    -- The public half as a browser takes it: the uncompressed point in unpadded base64url.
    public_key text NOT NULL CHECK (length(public_key) = 87),
    -- The private half as a PKCS#8 document, sealed with the installation's key for this
    -- installation and this public half.
    sealed bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
REVOKE ALL ON TABLE push_signing_key FROM PUBLIC;

-- A device is a channel of the type `push`. Its mark is the SHA-256 of the address its push
-- service gave it: one device turned on twice is one channel.
CREATE UNIQUE INDEX notification_devices ON notification_channels ((settings->>'mark'))
    WHERE type = 'push';
