CASE WHEN share_id!='' THEN COALESCE(NULLIF(subdomain,''),share_id) END AS share,
COALESCE(NULLIF(actual_model,''),NULLIF(requested_model,''),'-') AS model
