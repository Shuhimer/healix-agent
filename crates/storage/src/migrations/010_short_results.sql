-- What the model sees of a long result of a tool after the conversation was
-- shortened. The whole one stays in body.
ALTER TABLE messages ADD COLUMN short TEXT;
