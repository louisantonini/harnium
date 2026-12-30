-- Load flat catalog CSVs from repository root into in-memory DuckDB.

CREATE TABLE dependencies (
    key TEXT PRIMARY KEY CHECK (regexp_full_match(key, '[^.[:space:]]+(\.[^.[:space:]]+)+')),
    requirement TEXT NOT NULL CHECK (length(trim(requirement)) > 0),
    sha256 TEXT CHECK (sha256 IS NULL OR length(trim(sha256)) > 0),
    platform TEXT CHECK (platform IS NULL OR length(trim(platform)) > 0)
);

CREATE TABLE members (
    key TEXT PRIMARY KEY CHECK (regexp_full_match(key, '[^.[:space:]]+\.[^.[:space:]]+(\.[^.[:space:]]+)+') AND split_part(key, '.', 2) <> split_part(key, '.', 3)),
    source TEXT NOT NULL CHECK (length(trim(source)) > 0),
    description TEXT NOT NULL CHECK (length(trim(description)) > 0)
);

CREATE TYPE property_outcome AS ENUM ('unknown', 'verified', 'failing');

CREATE TABLE bindings (
    key TEXT PRIMARY KEY CHECK (regexp_full_match(key, '[^.[:space:]]+\.[^.[:space:]]+(\.[^.[:space:]]+)+') AND split_part(key, '.', 2) <> split_part(key, '.', 3)),
    transparency property_outcome NOT NULL DEFAULT 'unknown',
    cleanup property_outcome NOT NULL DEFAULT 'unknown'
);

CREATE TABLE properties (
    property TEXT CHECK (regexp_full_match(property, '[^.[:space:]]+(\.[^.[:space:]]+)+')),
    value TEXT CHECK (regexp_full_match(value, '[^[:space:]]+')),
    description TEXT NOT NULL CHECK (length(trim(description)) > 0),
    PRIMARY KEY (property, value)
);

CREATE TABLE prerequisites (
    binding TEXT REFERENCES bindings(key),
    property TEXT,
    value TEXT NOT NULL,
    PRIMARY KEY (binding, property),
    FOREIGN KEY (property, value) REFERENCES properties(property, value),
    CHECK (split_part(binding, '.', 1) = split_part(property, '.', 1))
);

INSERT INTO dependencies
SELECT key, requirement, sha256, platform
FROM read_csv('catalog/dependencies.csv', header = true, all_varchar = true, delim = ',');

INSERT INTO members
SELECT key, source, description
FROM read_csv('catalog/members.csv', header = true, all_varchar = true, delim = ',');

INSERT INTO bindings
SELECT key, transparency, cleanup
FROM read_csv('catalog/bindings.csv', header = true, all_varchar = true, delim = ',');

INSERT INTO properties
SELECT property, value, description
FROM read_csv('catalog/properties.csv', header = true, all_varchar = true, delim = ',');

INSERT INTO prerequisites
SELECT binding, property, value
FROM read_csv('catalog/prerequisites.csv', header = true, all_varchar = true, delim = ',');

-- Views.
CREATE VIEW harnesses AS
SELECT
    split_part(key, '.', 1) AS key,
    min(platform) AS platform
FROM dependencies
WHERE platform IS NOT NULL
GROUP BY split_part(key, '.', 1);

-- Cross-table validations.
SELECT error('harnesses: expected exactly one CLI platform for ' || split_part(key, '.', 1))
FROM dependencies
GROUP BY split_part(key, '.', 1)
HAVING count(platform) <> 1;

SELECT error('members: unknown harness for key ' || m.key)
FROM members m
WHERE split_part(m.key, '.', 1) NOT IN (SELECT key FROM harnesses);

SELECT error('bindings: unknown harness for key ' || b.key)
FROM bindings b
WHERE split_part(b.key, '.', 1) NOT IN (SELECT key FROM harnesses);

SELECT error('properties: unknown harness for property ' || property)
FROM properties
WHERE split_part(property, '.', 1) NOT IN (SELECT key FROM harnesses);

CREATE VIEW binding_conflicts AS
SELECT a.binding AS binding_a, b.binding AS binding_b, a.property, a.value AS value_a, b.value AS value_b
FROM prerequisites a
JOIN prerequisites b ON a.property = b.property AND a.binding < b.binding AND a.value <> b.value;

CREATE VIEW catalog AS
SELECT
    split_part(key, '.', 1) AS harness,
    split_part(key, '.', 2) AS interface,
    key,
    CASE WHEN m.key IS NOT NULL THEN 'native' ELSE 'derived' END AS kind,
    (b.key IS NOT NULL) AS bound,
    b.transparency,
    b.cleanup
FROM members m
FULL OUTER JOIN bindings b USING (key);

CREATE VIEW interfaces AS
SELECT DISTINCT harness || '.' || interface AS key
FROM catalog;

CREATE VIEW hierarchy AS
WITH nodes AS (
    SELECT DISTINCT
        array_to_string(parts[1:i], '.') AS key,
        CASE WHEN i > 1 THEN array_to_string(parts[1:i-1], '.') END AS parent
    FROM (
        SELECT string_split(key, '.') AS parts
        FROM catalog
    ),
    unnest(generate_series(1, len(parts))) AS t(i)
)
SELECT
    n.key,
    n.parent,
    (m.key IS NOT NULL) AS is_member,
    (b.key IS NOT NULL) AS bound
FROM nodes n
LEFT JOIN members m ON m.key = n.key
LEFT JOIN bindings b ON b.key = n.key;

CREATE VIEW interface_coverage AS
WITH totals AS (
    SELECT
        harness,
        interface,
        count(*) FILTER (WHERE kind = 'native' AND interface <> 'tui') AS known,
        count(*) FILTER (WHERE kind = 'native' AND bound AND interface <> 'tui') AS implemented,
        count(*) FILTER (WHERE kind = 'derived') AS derived,
        count(*) FILTER (WHERE kind = 'native' AND interface = 'tui') AS excluded
    FROM catalog
    GROUP BY harness, interface
)
SELECT
    harness,
    interface,
    known,
    implemented,
    round(100.0 * implemented / NULLIF(known, 0), 1) AS coverage_pct,
    derived,
    excluded
FROM totals;

CREATE VIEW coverage AS
SELECT
    harness,
    sum(known) AS known,
    sum(implemented) AS implemented,
    round(100.0 * sum(implemented) / NULLIF(sum(known), 0), 1) AS coverage_pct,
    sum(derived) AS derived,
    sum(excluded) AS excluded
FROM interface_coverage
GROUP BY harness;
