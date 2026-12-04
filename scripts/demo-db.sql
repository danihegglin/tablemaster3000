-- Sample data for trying TableMaster against a local PostgreSQL.
--   createdb tmdemo && psql tmdemo -f scripts/demo-db.sql
DROP SCHEMA IF EXISTS shop CASCADE;
CREATE SCHEMA shop;

CREATE TABLE shop.customers (
    id          serial PRIMARY KEY,
    name        text NOT NULL,
    email       text UNIQUE,
    country     text,
    signed_up   date NOT NULL DEFAULT current_date,
    vip         boolean NOT NULL DEFAULT false,
    notes       text
);

INSERT INTO shop.customers (name, email, country, signed_up, vip, notes)
SELECT 'Customer ' || g,
       'customer' || g || '@example.com',
       (ARRAY['CH','DE','FR','IT','AT','US','JP','BR'])[1 + g % 8],
       date '2020-01-01' + (g % 2000),
       g % 17 = 0,
       CASE WHEN g % 5 = 0 THEN NULL ELSE 'note #' || g END
FROM generate_series(1, 5000) g;

CREATE TABLE shop.orders (
    id           bigserial PRIMARY KEY,
    customer_id  int NOT NULL REFERENCES shop.customers(id),
    placed_at    timestamptz NOT NULL,
    status       text NOT NULL,
    total        numeric(12,2) NOT NULL,
    payload      jsonb
);

-- Two million rows: enough to see the grid stream and scroll a big result.
INSERT INTO shop.orders (customer_id, placed_at, status, total, payload)
SELECT 1 + g % 5000,
       timestamptz '2021-01-01' + (g || ' minutes')::interval,
       (ARRAY['new','paid','shipped','delivered','returned'])[1 + g % 5],
       round((random() * 900 + 10)::numeric, 2),
       jsonb_build_object('items', 1 + g % 7, 'coupon', g % 11 = 0)
FROM generate_series(1, 2000000) g;

CREATE VIEW shop.order_totals AS
SELECT c.id, c.name, count(*) AS orders, sum(o.total) AS revenue
FROM shop.customers c JOIN shop.orders o ON o.customer_id = c.id
GROUP BY c.id, c.name;

CREATE TABLE shop.audit_log (at timestamptz DEFAULT now(), message text);
INSERT INTO shop.audit_log (message) VALUES ('no primary key here, so this table opens read-only');
