-- Conservatively treat pre-upgrade plugin-view denies as owner-controlled so
-- an ambiguous legacy SetForRole restriction without a matching role_grant
-- cannot be cleared by an omitted grid input and expose inherited access.
-- Legacy non-plugin denies and new grid edits keep source = 'grid'.
UPDATE role_deny
SET source = 'owner_switch', updated_at = now()
WHERE source = 'grid'
  AND capability LIKE '%.view'
  AND capability NOT LIKE 'admin.%';
