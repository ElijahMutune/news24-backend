CREATE OR REPLACE FUNCTION news24_notify_article_change()
RETURNS TRIGGER AS $$
DECLARE
    event_name TEXT;
    payload JSON;
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.status <> 'published' THEN
            RETURN NEW;
        END IF;
        event_name := 'published';
    ELSE
        IF NEW.status = 'published' AND (
            OLD.status IS DISTINCT FROM NEW.status OR
            OLD.headline IS DISTINCT FROM NEW.headline OR
            OLD.summary IS DISTINCT FROM NEW.summary OR
            OLD.category IS DISTINCT FROM NEW.category OR
            OLD.featured_image_path IS DISTINCT FROM NEW.featured_image_path OR
            OLD.is_breaking IS DISTINCT FROM NEW.is_breaking
        ) THEN
            IF OLD.status <> 'published' THEN
                event_name := 'published';
            ELSE
                event_name := 'updated';
            END IF;
        ELSIF OLD.status = 'published' AND NEW.status <> 'published' THEN
            event_name := 'unpublished';
        ELSE
            RETURN NEW;
        END IF;
    END IF;

    payload := json_build_object(
        'event', event_name,
        'article_id', NEW.id,
        'headline', NEW.headline,
        'slug', NEW.slug,
        'category', NEW.category,
        'is_breaking', NEW.is_breaking,
        'status', NEW.status,
        'published_at', NEW.published_at
    );

    PERFORM pg_notify('news24_article_events', payload::TEXT);

    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER news24_article_change_notification
AFTER INSERT OR UPDATE OF
    status, headline, summary, category,
    featured_image_path, is_breaking
ON articles
FOR EACH ROW
EXECUTE FUNCTION news24_notify_article_change();