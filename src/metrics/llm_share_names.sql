-- One name per Share: the latest one recorded in the window. SQLite takes
-- share_name from the row that holds MAX(service_time).
WITH share_names AS MATERIALIZED (
    SELECT share_id, subdomain AS share_name, MAX(service_time)
    FROM llm_analytics
    WHERE service_time>=?1 AND service_time<?2 AND share_id!='' AND subdomain!=''
    GROUP BY share_id
)
