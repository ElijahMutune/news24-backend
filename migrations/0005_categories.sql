CREATE TABLE categories (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name VARCHAR(80) NOT NULL,
    slug VARCHAR(120) NOT NULL UNIQUE,
    description TEXT,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    created_by UUID REFERENCES users(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE UNIQUE INDEX categories_name_lower_idx
    ON categories (LOWER(name));

CREATE INDEX categories_active_name_idx
    ON categories (is_active, name);

WITH category_names AS (
    SELECT unnest(ARRAY[
        'World',
        'Africa',
        'Kenya',
        'Business',
        'Technology',
        'Sports',
        'Science',
        'Entertainment'
    ]::TEXT[]) AS name

    UNION

    SELECT DISTINCT BTRIM(category)
    FROM articles
    WHERE BTRIM(category) <> ''
)
INSERT INTO categories (name, slug, created_by)
SELECT
    name,
    COALESCE(
        NULLIF(
            TRIM(BOTH '-' FROM REGEXP_REPLACE(LOWER(name), '[^a-z0-9]+', '-', 'g')),
            ''
        ),
        'category'
    ) || '-' || SUBSTRING(MD5(LOWER(name)) FROM 1 FOR 8),
    (
        SELECT id
        FROM users
        WHERE role = 'main_admin'
        ORDER BY created_at ASC
        LIMIT 1
    )
FROM category_names
ON CONFLICT DO NOTHING;