-- TableMaster example database (PostgreSQL): four schemas, so schema views
-- and the multiview have something to show, and one big table for the grid.
-- Loaded automatically by docker-compose.yml on first start; it can also be
-- loaded by hand: psql -d tmexample -f example-db/postgres/01-schema.sql

-- The empty default schema would only add a blank pane to the multiview.
DROP SCHEMA IF EXISTS public;

-- shop: customers, products, and one million orders ----------------------------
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

CREATE TABLE shop.products (
    id          serial PRIMARY KEY,
    sku         text NOT NULL UNIQUE,
    name        text NOT NULL,
    category    text NOT NULL,
    price       numeric(10,2) NOT NULL,
    active      boolean NOT NULL DEFAULT true
);

INSERT INTO shop.products (sku, name, category, price, active)
SELECT 'SKU-' || lpad(g::text, 5, '0'),
       (ARRAY['Desk','Chair','Lamp','Shelf','Monitor','Keyboard','Mouse','Cable'])[1 + g % 8] || ' ' || g,
       (ARRAY['furniture','furniture','lighting','furniture','electronics','electronics','electronics','accessories'])[1 + g % 8],
       round((5 + (g * 37) % 995)::numeric, 2),
       g % 23 <> 0
FROM generate_series(1, 500) g;

CREATE TABLE shop.orders (
    id           bigserial PRIMARY KEY,
    customer_id  int NOT NULL REFERENCES shop.customers(id),
    placed_at    timestamptz NOT NULL,
    status       text NOT NULL,
    total        numeric(12,2) NOT NULL,
    payload      jsonb
);

-- One million rows: enough to watch the grid stream and scroll a big result.
INSERT INTO shop.orders (customer_id, placed_at, status, total, payload)
SELECT 1 + g % 5000,
       timestamptz '2021-01-01' + (g || ' minutes')::interval,
       (ARRAY['new','paid','shipped','delivered','returned'])[1 + g % 5],
       round((10 + (g::bigint * 7919) % 90000 / 100.0)::numeric, 2),
       jsonb_build_object('items', 1 + g % 7, 'coupon', g % 11 = 0)
FROM generate_series(1, 1000000) g;

CREATE INDEX ON shop.orders (customer_id);

CREATE VIEW shop.order_totals AS
SELECT c.id, c.name, count(*) AS orders, sum(o.total) AS revenue
FROM shop.customers c JOIN shop.orders o ON o.customer_id = c.id
GROUP BY c.id, c.name;

CREATE TABLE shop.audit_log (at timestamptz DEFAULT now(), message text);
INSERT INTO shop.audit_log (message) VALUES ('no primary key here, so this table opens read-only');

-- sales: reps and deals -------------------------------------------------------
DROP SCHEMA IF EXISTS sales CASCADE;
CREATE SCHEMA sales;

CREATE TABLE sales.reps (
    id      serial PRIMARY KEY,
    name    text NOT NULL,
    region  text NOT NULL,
    quota   numeric(12,2) NOT NULL
);

INSERT INTO sales.reps (name, region, quota)
SELECT 'Rep ' || g, (ARRAY['EMEA','AMER','APAC'])[1 + g % 3], 250000 + g * 10000
FROM generate_series(1, 24) g;

CREATE TABLE sales.deals (
    id          serial PRIMARY KEY,
    rep_id      int NOT NULL REFERENCES sales.reps(id),
    customer    text NOT NULL,
    stage       text NOT NULL,
    amount      numeric(12,2) NOT NULL,
    opened_on   date NOT NULL,
    closed_on   date
);

INSERT INTO sales.deals (rep_id, customer, stage, amount, opened_on, closed_on)
SELECT 1 + g % 24,
       'Account ' || (1 + g % 700),
       (ARRAY['lead','qualified','proposal','won','lost'])[1 + g % 5],
       round((1000 + (g * 4513) % 99000)::numeric, 2),
       date '2023-01-01' + (g % 700),
       CASE WHEN g % 5 IN (3, 4) THEN date '2023-01-01' + (g % 700) + (g % 90) END
FROM generate_series(1, 3000) g;

-- hr: departments and employees ----------------------------------------------
DROP SCHEMA IF EXISTS hr CASCADE;
CREATE SCHEMA hr;

CREATE TABLE hr.departments (
    id      serial PRIMARY KEY,
    name    text NOT NULL UNIQUE
);

INSERT INTO hr.departments (name)
VALUES ('Engineering'), ('Sales'), ('Support'), ('Finance'), ('People'), ('Marketing');

CREATE TABLE hr.employees (
    id             serial PRIMARY KEY,
    department_id  int NOT NULL REFERENCES hr.departments(id),
    manager_id     int REFERENCES hr.employees(id),
    first_name     text NOT NULL,
    last_name      text NOT NULL,
    hired_on       date NOT NULL,
    salary         numeric(10,2) NOT NULL
);

INSERT INTO hr.employees (department_id, manager_id, first_name, last_name, hired_on, salary)
SELECT 1 + g % 6,
       CASE WHEN g > 6 THEN 1 + g % 6 END,
       (ARRAY['Anna','Ben','Chiara','David','Elif','Felix','Giulia','Hugo','Ines','Jonas'])[1 + g % 10],
       (ARRAY['Meier','Rossi','Dubois','Schmid','Keller','Weber','Huber','Moser'])[1 + g % 8],
       date '2015-03-01' + (g * 11) % 3500,
       60000 + (g * 1733) % 90000
FROM generate_series(1, 400) g;

-- inventory: warehouses and stock levels, no primary key on the log -----------
DROP SCHEMA IF EXISTS inventory CASCADE;
CREATE SCHEMA inventory;

CREATE TABLE inventory.warehouses (
    code    text PRIMARY KEY,
    city    text NOT NULL
);

INSERT INTO inventory.warehouses (code, city)
VALUES ('ZRH', 'Zurich'), ('BER', 'Berlin'), ('MIL', 'Milan'), ('LYS', 'Lyon');

CREATE TABLE inventory.stock (
    warehouse   text NOT NULL REFERENCES inventory.warehouses(code),
    product_id  int NOT NULL,
    quantity    int NOT NULL,
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (warehouse, product_id)
);

INSERT INTO inventory.stock (warehouse, product_id, quantity)
SELECT w.code, p, (p * 13 + length(w.code) * 7) % 250
FROM inventory.warehouses w, generate_series(1, 500) p;

-- Append-only log without a primary key: TableMaster opens it read-only.
CREATE TABLE inventory.movements (
    at          timestamptz NOT NULL,
    warehouse   text NOT NULL,
    product_id  int NOT NULL,
    delta       int NOT NULL,
    reason      text
);

INSERT INTO inventory.movements (at, warehouse, product_id, delta, reason)
SELECT timestamptz '2024-01-01' + (g || ' hours')::interval,
       (ARRAY['ZRH','BER','MIL','LYS'])[1 + g % 4],
       1 + g % 500,
       (g % 41) - 20,
       (ARRAY['restock','sale','return','correction'])[1 + g % 4]
FROM generate_series(1, 20000) g;

ANALYZE;
