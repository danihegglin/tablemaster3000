-- TableMaster example database (MariaDB / MySQL). MariaDB treats every
-- database as a schema, so this creates three: shop, sales and hr.
-- Loaded automatically by docker-compose.yml on first start (as root).
-- Row generation uses MariaDB's built-in SEQUENCE engine (seq_1_to_N).

CREATE DATABASE IF NOT EXISTS shop;
CREATE DATABASE IF NOT EXISTS sales;
CREATE DATABASE IF NOT EXISTS hr;
GRANT ALL PRIVILEGES ON shop.* TO 'tm'@'%';
GRANT ALL PRIVILEGES ON sales.* TO 'tm'@'%';
GRANT ALL PRIVILEGES ON hr.* TO 'tm'@'%';

-- shop -----------------------------------------------------------------------
USE shop;

CREATE TABLE customers (
    id          INT AUTO_INCREMENT PRIMARY KEY,
    name        VARCHAR(100) NOT NULL,
    email       VARCHAR(200) UNIQUE,
    country     CHAR(2),
    signed_up   DATE NOT NULL,
    vip         BOOLEAN NOT NULL DEFAULT FALSE,
    notes       TEXT
);

INSERT INTO customers (name, email, country, signed_up, vip, notes)
SELECT CONCAT('Customer ', seq),
       CONCAT('customer', seq, '@example.com'),
       ELT(1 + seq % 8, 'CH','DE','FR','IT','AT','US','JP','BR'),
       DATE '2020-01-01' + INTERVAL (seq % 2000) DAY,
       seq % 17 = 0,
       IF(seq % 5 = 0, NULL, CONCAT('note #', seq))
FROM seq_1_to_5000;

CREATE TABLE products (
    id          INT AUTO_INCREMENT PRIMARY KEY,
    sku         VARCHAR(20) NOT NULL UNIQUE,
    name        VARCHAR(100) NOT NULL,
    category    VARCHAR(40) NOT NULL,
    price       DECIMAL(10,2) NOT NULL,
    active      BOOLEAN NOT NULL DEFAULT TRUE
);

INSERT INTO products (sku, name, category, price, active)
SELECT CONCAT('SKU-', LPAD(seq, 5, '0')),
       CONCAT(ELT(1 + seq % 8, 'Desk','Chair','Lamp','Shelf','Monitor','Keyboard','Mouse','Cable'), ' ', seq),
       ELT(1 + seq % 8, 'furniture','furniture','lighting','furniture','electronics','electronics','electronics','accessories'),
       5 + (seq * 37) % 995,
       seq % 23 <> 0
FROM seq_1_to_500;

CREATE TABLE orders (
    id           BIGINT AUTO_INCREMENT PRIMARY KEY,
    customer_id  INT NOT NULL,
    placed_at    DATETIME NOT NULL,
    status       VARCHAR(20) NOT NULL,
    total        DECIMAL(12,2) NOT NULL,
    payload      JSON,
    KEY (customer_id),
    FOREIGN KEY (customer_id) REFERENCES customers(id)
);

INSERT INTO orders (customer_id, placed_at, status, total, payload)
SELECT 1 + seq % 5000,
       TIMESTAMP '2021-01-01 00:00:00' + INTERVAL seq MINUTE,
       ELT(1 + seq % 5, 'new','paid','shipped','delivered','returned'),
       10 + (seq * 7919) % 90000 / 100,
       JSON_OBJECT('items', 1 + seq % 7, 'coupon', seq % 11 = 0)
FROM seq_1_to_200000;

CREATE VIEW order_totals AS
SELECT c.id, c.name, c.country, COUNT(o.id) AS orders, COALESCE(SUM(o.total), 0) AS revenue
FROM customers c LEFT JOIN orders o ON o.customer_id = c.id
GROUP BY c.id, c.name, c.country;

-- sales ----------------------------------------------------------------------
USE sales;

CREATE TABLE reps (
    id      INT AUTO_INCREMENT PRIMARY KEY,
    name    VARCHAR(100) NOT NULL,
    region  VARCHAR(10) NOT NULL,
    quota   DECIMAL(12,2) NOT NULL
);

INSERT INTO reps (name, region, quota)
SELECT CONCAT('Rep ', seq), ELT(1 + seq % 3, 'EMEA','AMER','APAC'), 250000 + seq * 10000
FROM seq_1_to_24;

CREATE TABLE deals (
    id          INT AUTO_INCREMENT PRIMARY KEY,
    rep_id      INT NOT NULL,
    customer    VARCHAR(100) NOT NULL,
    stage       VARCHAR(20) NOT NULL,
    amount      DECIMAL(12,2) NOT NULL,
    opened_on   DATE NOT NULL,
    closed_on   DATE,
    FOREIGN KEY (rep_id) REFERENCES reps(id)
);

INSERT INTO deals (rep_id, customer, stage, amount, opened_on, closed_on)
SELECT 1 + seq % 24,
       CONCAT('Account ', 1 + seq % 700),
       ELT(1 + seq % 5, 'lead','qualified','proposal','won','lost'),
       1000 + (seq * 4513) % 99000,
       DATE '2023-01-01' + INTERVAL (seq % 700) DAY,
       IF(seq % 5 IN (3, 4), DATE '2023-01-01' + INTERVAL (seq % 700 + seq % 90) DAY, NULL)
FROM seq_1_to_3000;

-- hr -------------------------------------------------------------------------
USE hr;

CREATE TABLE departments (
    id      INT AUTO_INCREMENT PRIMARY KEY,
    name    VARCHAR(50) NOT NULL UNIQUE
);

INSERT INTO departments (name)
VALUES ('Engineering'), ('Sales'), ('Support'), ('Finance'), ('People'), ('Marketing');

CREATE TABLE employees (
    id             INT AUTO_INCREMENT PRIMARY KEY,
    department_id  INT NOT NULL,
    first_name     VARCHAR(50) NOT NULL,
    last_name      VARCHAR(50) NOT NULL,
    hired_on       DATE NOT NULL,
    salary         DECIMAL(10,2) NOT NULL,
    FOREIGN KEY (department_id) REFERENCES departments(id)
);

INSERT INTO employees (department_id, first_name, last_name, hired_on, salary)
SELECT 1 + seq % 6,
       ELT(1 + seq % 10, 'Anna','Ben','Chiara','David','Elif','Felix','Giulia','Hugo','Ines','Jonas'),
       ELT(1 + seq % 8, 'Meier','Rossi','Dubois','Schmid','Keller','Weber','Huber','Moser'),
       DATE '2015-03-01' + INTERVAL ((seq * 11) % 3500) DAY,
       60000 + (seq * 1733) % 90000
FROM seq_1_to_400;

-- Audit log without a primary key: TableMaster opens it read-only.
CREATE TABLE salary_changes (
    employee_id  INT NOT NULL,
    changed_at   DATETIME NOT NULL,
    old_salary   DECIMAL(10,2),
    new_salary   DECIMAL(10,2) NOT NULL
);

INSERT INTO salary_changes (employee_id, changed_at, old_salary, new_salary)
SELECT 1 + seq % 400,
       TIMESTAMP '2022-01-01 09:00:00' + INTERVAL seq DAY,
       IF(seq % 9 = 0, NULL, 60000 + (seq * 1733) % 90000),
       62000 + (seq * 1733) % 90000
FROM seq_1_to_1200;
