-- The status of a destination is independent of individual unlisted jobs.
-- A recovered client may still have older jobs waiting for their next read.
CREATE TABLE failed_client_outages (client text PRIMARY KEY);
INSERT INTO failed_client_outages SELECT DISTINCT client FROM failed_releases WHERE client_hold;
