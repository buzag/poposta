-- Profile pictures for people signed in to PoPosta (shown inside the app
-- only, never in mail). A small square JPEG, cropped in the browser.
ALTER TABLE users ADD COLUMN avatar bytea;
ALTER TABLE users ADD COLUMN avatar_version bigint NOT NULL DEFAULT 0;
