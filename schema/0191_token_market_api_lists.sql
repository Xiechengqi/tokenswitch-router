-- A supplier accepts an API or it does not. The former fixed/passthrough
-- choice only hid supply: the scheduler already matches a fixed Share to its
-- own model and a passthrough one to its filter.
UPDATE token_market_api_rules SET rules=(
 SELECT json_group_object(s.key,json(CASE s.type WHEN 'object'
  THEN (SELECT json_group_array(a.key) FROM json_each(s.value) a) ELSE s.value END))
 FROM json_each(token_market_api_rules.rules) s);
