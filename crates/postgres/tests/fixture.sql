CREATE ROLE reader LOGIN PASSWORD 'reader-pw';
CREATE ROLE viewer LOGIN PASSWORD 'viewer-pw';
CREATE ROLE boss LOGIN SUPERUSER PASSWORD 'boss-pw';
CREATE SCHEMA app;
GRANT USAGE, CREATE ON SCHEMA app TO reader;
CREATE TYPE app.mood AS ENUM ('sad', 'ok', 'happy');

CREATE TABLE app.people (id int PRIMARY KEY, name varchar(40) NOT NULL, mood app.mood, balance numeric(12,2),
  born timestamptz, tags text[], extra jsonb, ref uuid, active bool NOT NULL, raw bytea);
INSERT INTO app.people SELECT i, 'user-' || i, (ARRAY['sad','ok','happy',NULL])[1 + i % 4]::app.mood, i * 1.25,
  '2020-01-01 00:00:00+00'::timestamptz + i * interval '1 day', ARRAY['a', 'b,' || i], jsonb_build_object('n', i),
  ('00000000-0000-0000-0000-' || lpad(i::text, 12, '0'))::uuid, i % 2 = 0, '\x00ff' FROM generate_series(1, 500) i;

CREATE TABLE app.by_time (at timestamptz, n numeric, PRIMARY KEY (at, n), UNIQUE (n, at));
INSERT INTO app.by_time SELECT '2024-01-01'::timestamptz + (i / 3) * interval '1.000001 second', i % 3 + 0.5 FROM generate_series(0, 299) i;
-- 글자로 정렬하면 순서가 틀리는 키
CREATE TABLE app.by_numeric (n numeric PRIMARY KEY);
INSERT INTO app.by_numeric SELECT i FROM generate_series(1, 120) i;
CREATE TABLE app.by_text (code text PRIMARY KEY);
INSERT INTO app.by_text SELECT chr(65 + i % 26) || CASE WHEN i % 2 = 0 THEN '-' ELSE 'é' END || i FROM generate_series(1, 200) i;

CREATE TABLE app.nullable_unique (a int UNIQUE);
CREATE TABLE app.partial_unique (a int NOT NULL);
CREATE UNIQUE INDEX ON app.partial_unique (a) WHERE a > 0;
CREATE TABLE app.unique_not_null (x int, a int NOT NULL UNIQUE);
CREATE TABLE app."we""ird; table" ("sel ect" int PRIMARY KEY, "한글" text);
INSERT INTO app."we""ird; table" VALUES (1, '값');
CREATE VIEW app.active_people AS SELECT id, name FROM app.people WHERE active;
CREATE SEQUENCE app.counter;
CREATE TABLE app.writable (id int PRIMARY KEY);
CREATE TABLE app.wide AS SELECT i AS id, repeat('x', 100000) AS body FROM generate_series(1, 300) i;

-- 외래 키(복합 포함), 인덱스, 통계
CREATE TABLE app.orders (id int PRIMARY KEY, person_id int REFERENCES app.people, at timestamptz, n numeric,
  memo text, FOREIGN KEY (n, at) REFERENCES app.by_time (n, at));
CREATE INDEX ON app.orders (person_id, memo);
CREATE INDEX ON app.orders (memo) WHERE id > 5;
CREATE INDEX ON app.orders (lower(memo));
INSERT INTO app.orders SELECT i, 1 + i % 7 FROM generate_series(1, 200) i;
CREATE TABLE app.parts (id int PRIMARY KEY, v int) PARTITION BY RANGE (id);
CREATE TABLE app.parts_1 PARTITION OF app.parts FOR VALUES FROM (0) TO (100);
INSERT INTO app.parts SELECT i, i FROM generate_series(0, 99) i;
ANALYZE app.people, app.orders, app.parts_1;
GRANT SELECT ON ALL TABLES IN SCHEMA app TO reader, viewer;
GRANT USAGE ON SCHEMA app TO viewer;
GRANT ALL ON app.writable, app.people TO reader;
GRANT ALL ON SEQUENCE app.counter TO reader;
CREATE TABLE app.secret (id int PRIMARY KEY);
CREATE FUNCTION app.sneaky() RETURNS int LANGUAGE plpgsql AS $$
BEGIN PERFORM set_config('transaction_read_only', 'off', false); INSERT INTO app.writable VALUES (99); RETURN 1; END $$;
