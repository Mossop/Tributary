-- The Slack workspace (or Enterprise Grid org) id an account's to-dos page
-- URL needs, which the Slack MCP tools don't give.
ALTER TABLE accounts ADD COLUMN workspace_id TEXT;
