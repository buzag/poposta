-- Send & archive archives the conversation when you press it (not when the
-- 6-second hold ends). This is the undo token of that archive, so undoing
-- the send puts the conversation back where it was.
ALTER TABLE pending_sends ADD COLUMN archive_undo uuid;
