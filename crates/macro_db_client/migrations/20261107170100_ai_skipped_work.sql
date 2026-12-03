-- AI work skipped because the person's organization could not pay for it:
-- one row per person, feature and day, counting the skipped items (calls not
-- summarized, emails not sorted, chats not named). The app shows the counts
-- to suggest adding credits. Rows go with the person.
CREATE TABLE ai_skipped_work (
    user_id TEXT NOT NULL REFERENCES "User"(id) ON DELETE CASCADE ON UPDATE CASCADE,
    -- An `ai_usage::AiFeature` in its snake_case form.
    feature TEXT NOT NULL,
    day DATE NOT NULL,
    count INTEGER NOT NULL CHECK (count > 0),
    PRIMARY KEY (user_id, feature, day)
);
