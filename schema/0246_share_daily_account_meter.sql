-- Older Clients counted a request once for every app its Provider serves, so
-- these figures could be a multiple of the truth. Clients report them again
-- within the hour. The readings go too: they remember the highest value seen,
-- and a correct figure next to it would look like private use of a rented
-- account.
DELETE FROM share_daily_capacity;
DELETE FROM share_daily_readings;
