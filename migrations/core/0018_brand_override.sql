CREATE TABLE brand_override (
    id uuid PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL,
    company_id uuid NOT NULL UNIQUE REFERENCES company,
    display_name text CHECK (
        display_name IS NULL
        OR (btrim(display_name) <> '' AND display_name !~ '[[:cntrl:]]')
    ),
    accent_colour char(7) CHECK (
        accent_colour IS NULL OR accent_colour ~ '^#[0-9a-f]{6}$'
    ),
    logo_png bytea CHECK (
        logo_png IS NULL
        OR (
            octet_length(logo_png) BETWEEN 1 AND 524288
            AND substring(logo_png FROM 1 FOR 8) = E'\\x89504e470d0a1a0a'
        )
    ),
    logo_removed boolean NOT NULL DEFAULT false,
    CHECK (NOT (logo_removed AND logo_png IS NOT NULL))
);
