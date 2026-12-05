-- Address book entries without a name take the one people use when they
-- write to the mailbox (their latest mail, not spam).
UPDATE contacts c SET name = s.name
FROM (
    SELECT DISTINCT ON (inbox_id, lower(from_email)) inbox_id, lower(from_email) AS email, btrim(from_name, ' "''') AS name
    FROM mail_index
    WHERE NOT is_sent AND NOT is_draft AND NOT in_spam AND COALESCE(from_name, '') <> '' AND from_email <> ''
    ORDER BY inbox_id, lower(from_email), received_at DESC
) s
WHERE c.inbox_id = s.inbox_id AND c.email = s.email AND c.name = ''
  AND s.name <> '' AND position('@' in s.name) = 0;
