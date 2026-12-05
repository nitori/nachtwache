-- `ignore_query_params` is now written like `canonical_ignore_params`:
-- "starts with" is `^utm_` instead of `utm_*`.
UPDATE sites
SET ignore_query_params = (
    SELECT json_group_array(
        CASE
            WHEN value LIKE '%*' THEN '^' || substr(value, 1, length(value) - 1)
            ELSE value
        END
    )
    FROM json_each(sites.ignore_query_params)
)
WHERE ignore_query_params LIKE '%*%';
