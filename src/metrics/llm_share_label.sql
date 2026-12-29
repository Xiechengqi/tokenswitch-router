CASE WHEN share_id!='' THEN COALESCE(share_name,NULLIF(subdomain,''),share_id) END
