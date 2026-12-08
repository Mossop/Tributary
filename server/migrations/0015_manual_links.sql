-- Items the user grouped by hand, as pairs of item URLs (`a` < `b`). Joining
-- two groups stores a pair for every combination of their items, so removing
-- one item leaves the others together.
CREATE TABLE manual_links (
    a TEXT NOT NULL,
    b TEXT NOT NULL,
    PRIMARY KEY (a, b)
);

CREATE INDEX manual_links_b ON manual_links (b);
