CREATE TYPE mood AS ENUM ('sad', 'ok', 'it''s fine');

CREATE TABLE every_type (
    id integer PRIMARY KEY,
    hugeint_col hugeint,
    decimal_col decimal(38, 4),
    double_col double,
    text_col varchar,
    blob_col blob,
    bool_col boolean,
    date_col date,
    timestamp_ns_col timestamp_ns,
    timestamptz_col timestamptz,
    interval_col interval,
    json_col json,
    uuid_col uuid,
    mood_col mood,
    list_col integer[],
    array_col integer[3],
    struct_col struct (a integer, b varchar),
    map_col map (varchar, integer),
    union_col union (num integer, str varchar),
    bit_col bit,
    doubled integer GENERATED ALWAYS AS (id * 2) VIRTUAL
);

INSERT INTO every_type VALUES
    (
        1, -170141183460469231731687303715884105728, -12345678.1234, 1e308, 'line one' || chr(10) || 'line two',
        '\x00\xFF'::blob, FALSE, '2026-01-31', '2026-01-31 23:59:59.123456789', '2026-01-31 23:59:59+00',
        INTERVAL '1 month 2 days', '{"a": [1, 2]}', '6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c', 'it''s fine', [1, NULL, 3],
        [1, 2, 3], {'a': 1, 'b': 'x'}, MAP {'a': 1}, union_value(num := 1), '0101'::bit
    ),
    (
        2, 170141183460469231731687303715884105727, 99999999.9999, 'infinity', '', '', TRUE, '9999-12-31',
        '1970-01-01', '1970-01-01 00:00:00+00', INTERVAL '-3 seconds', '"text"', NULL, 'sad', [], NULL, NULL,
        MAP {}, union_value(str := 'NULL'), '1'::bit
    ),
    (
        3, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
        NULL
    );

CREATE TABLE event_log (
    logged_at timestamp NOT NULL,
    level varchar(10) NOT NULL,
    message varchar
);

INSERT INTO event_log (logged_at, level, message) VALUES
    ('2026-01-01 00:00:00', 'info', 'started'),
    ('2026-01-01 00:00:00', 'info', 'started'),
    ('2026-01-01 00:00:01', 'warn', NULL);

CREATE TABLE customers (
    id integer PRIMARY KEY,
    name varchar(100) NOT NULL,
    email varchar(200) NOT NULL UNIQUE
);

CREATE TABLE orders (
    id integer PRIMARY KEY,
    customer_id integer NOT NULL,
    status varchar(20) NOT NULL DEFAULT 'open',
    updated_at timestamp NOT NULL DEFAULT '2026-01-01 00:00:00',
    FOREIGN KEY (customer_id) REFERENCES customers (id)
);

CREATE INDEX orders_customer_idx ON orders (customer_id);

CREATE TABLE order_lines (
    order_id integer NOT NULL,
    line_no integer NOT NULL,
    product varchar(100) NOT NULL,
    quantity integer NOT NULL CHECK (quantity > 0),
    unit_price decimal(10, 2) NOT NULL,
    PRIMARY KEY (order_id, line_no),
    FOREIGN KEY (order_id) REFERENCES orders (id)
);

INSERT INTO customers (id, name, email) VALUES
    (1, 'Ada Lovelace', 'ada@example.com'),
    (2, 'Alan Turing', 'alan@example.com'),
    (3, 'Grace Hopper', 'grace@example.com');

INSERT INTO orders (id, customer_id, status) VALUES
    (1, 1, 'open'),
    (2, 1, 'shipped'),
    (3, 2, 'open');

INSERT INTO order_lines (order_id, line_no, product, quantity, unit_price) VALUES
    (1, 1, 'Notebook', 2, 3.50),
    (1, 2, 'Pencil', 10, 0.25),
    (2, 1, 'Lamp', 1, 24.99),
    (3, 1, 'Notebook', 1, 3.50);

CREATE VIEW customer_orders AS
SELECT c.id AS customer_id, c.name, o.id AS order_id, o.status
FROM customers c
JOIN orders o ON o.customer_id = c.id;

CREATE MACRO order_total(the_order) AS (
    SELECT coalesce(sum(quantity * unit_price), 0) FROM order_lines WHERE order_id = the_order
);

CREATE TABLE "Mixed Case ""Quoted"" `Table`" (
    "Id" integer NOT NULL PRIMARY KEY,
    "select" varchar,
    "with space" varchar,
    "semi;colon--" varchar
);

INSERT INTO "Mixed Case ""Quoted"" `Table`" VALUES (1, 'reserved word', 'space', 'hostile');

CREATE TABLE "café_menü" (
    id integer NOT NULL PRIMARY KEY,
    "naïve_name" varchar,
    "日本語" varchar
);

INSERT INTO "café_menü" VALUES (1, 'crème brûlée', 'こんにちは');

CREATE TABLE big_table (
    id integer PRIMARY KEY,
    label varchar(20) NOT NULL,
    amount decimal(10, 2) NOT NULL,
    created_at timestamp NOT NULL
);

INSERT INTO big_table (id, label, amount, created_at)
SELECT n, 'row ' || n, (n % 1000) / 10.0, TIMESTAMP '2026-01-01 00:00:00' + to_seconds(n)
FROM range(1, 100001) AS numbers (n);
