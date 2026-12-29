-- Lease protection starts at checkout, or at upgrade for existing rentals.
-- The older audit identity remains the historical order snapshot.
ALTER TABLE online_client_leases ADD COLUMN original_egress_ip TEXT;
ALTER TABLE online_client_leases ADD COLUMN original_country TEXT;
ALTER TABLE online_client_leases ADD COLUMN original_ai_json TEXT;
ALTER TABLE online_client_leases ADD COLUMN change_checks_json TEXT;
ALTER TABLE client_termination_previews ADD COLUMN change_waiver_json TEXT;
ALTER TABLE client_market_terminations ADD COLUMN change_waiver_json TEXT;

-- Same 24-hour freshness window as ai_reach::public. Never import a streak.
CREATE VIEW online_client_lease_baseline AS
SELECT installation_id,egress_ip,country_code,
       json_object(
           'claude',CASE WHEN json_extract(ai,'$.claude.checkedAt') BETWEEN unixepoch()-86400 AND unixepoch()
                           AND json_extract(ai,'$.claude.state') IN ('ok','blocked')
                     THEN json_extract(ai,'$.claude.state') ELSE 'unknown' END,
           'openai',CASE WHEN json_extract(ai,'$.openai.checkedAt') BETWEEN unixepoch()-86400 AND unixepoch()
                           AND json_extract(ai,'$.openai.state') IN ('ok','blocked')
                     THEN json_extract(ai,'$.openai.state') ELSE 'unknown' END
       ) AS ai_states
FROM (SELECT installation_id,egress_ip,country_code,
             CASE WHEN json_valid(check_json) AND egress_ip IS NOT NULL
                  THEN json_extract(check_json,'$.aiReach') END AS ai
      FROM online_client_listings);

UPDATE online_client_leases AS r
SET original_egress_ip=b.egress_ip,original_country=b.country_code,original_ai_json=b.ai_states
FROM online_client_lease_baseline b
WHERE r.installation_id=b.installation_id AND r.released_at IS NULL
  AND r.state IN ('starting','active') AND r.cutoff_at IS NULL;

CREATE TRIGGER online_client_freeze_egress AFTER INSERT ON online_client_leases
BEGIN
    UPDATE online_client_leases SET (original_egress_ip,original_country,original_ai_json)=(
        SELECT egress_ip,country_code,ai_states FROM online_client_lease_baseline
        WHERE installation_id=NEW.installation_id
    ) WHERE id=NEW.id;
END;
