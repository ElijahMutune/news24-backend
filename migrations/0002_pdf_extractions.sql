CREATE TABLE pdf_extractions (
    media_asset_id UUID PRIMARY KEY
        REFERENCES media_assets(id) ON DELETE CASCADE,

    extracted_text TEXT NOT NULL,

    page_count INTEGER NOT NULL
        CHECK (page_count >= 0),

    extracted_characters INTEGER NOT NULL
        CHECK (extracted_characters >= 0),

    converted_article_id UUID UNIQUE
        REFERENCES articles(id) ON DELETE SET NULL,

    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);