-- The only way to take a number. The app role can no longer write the counter, so a bug
-- cannot rewind numbering; this function only ever moves it forward by one. The row lock
-- it takes lasts until the caller's transaction ends, which serialises concurrent issues.
CREATE FUNCTION finance_next_number(p_company uuid, p_kind text) RETURNS bigint
LANGUAGE sql SECURITY DEFINER SET search_path = public, pg_temp AS $$
    INSERT INTO finance_number_counter (company_id, kind, next_value)
    VALUES (p_company, p_kind, 2)
    ON CONFLICT (company_id, kind)
    DO UPDATE SET next_value = finance_number_counter.next_value + 1
    RETURNING next_value - 1
$$;
