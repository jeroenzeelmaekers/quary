CREATE TABLE every_type (
    id integer PRIMARY KEY AUTOINCREMENT,
    int_col int,
    big_int bigint,
    real_col real,
    double_col double precision,
    decimal_col decimal(12, 4),
    text_col text,
    varchar_col varchar(40),
    blob_col blob,
    bool_col boolean,
    date_col date,
    datetime_col datetime,
    json_col json,
    uuid_col uuid,
    untyped
);

INSERT INTO every_type (
    int_col, big_int, real_col, double_col, decimal_col, text_col, varchar_col, blob_col, bool_col, date_col,
    datetime_col, json_col, uuid_col, untyped
) VALUES
    (
        -2147483648, -9223372036854775808, -1.5, -2.25, -12345678.1234, 'line one' || char(10) || 'line two',
        'O''Brien', X'00FF', FALSE, '2026-01-31', '2026-01-31 23:59:59.123456', '{"a": [1, 2]}',
        '6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c', 'text'
    ),
    (
        2147483647, 9223372036854775807, 9e999, 1.7e308, 99999999.9999, '', 'émoji 🦀', X'', TRUE, '9999-12-31',
        '1970-01-01 00:00:00', '"text"', '', 5
    ),
    ('not a number', 1.5, 'nor this', X'DEADBEEF', 'n/a', 5, 1.5, 'text', 2, 0, 1.7e9, 'not json', 7, X'00'),
    (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);

CREATE TABLE event_log (
    logged_at datetime NOT NULL,
    level varchar(10) NOT NULL,
    message text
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
    customer_id bigint NOT NULL,
    status varchar(20) NOT NULL DEFAULT 'open',
    updated_at datetime NOT NULL DEFAULT CURRENT_TIMESTAMP,
    touched integer NOT NULL DEFAULT 0,
    CONSTRAINT orders_customer_fk FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE CASCADE
);

CREATE INDEX orders_customer_idx ON orders (customer_id);

CREATE TABLE order_lines (
    order_id bigint NOT NULL,
    line_no int NOT NULL,
    product varchar(100) NOT NULL,
    quantity int NOT NULL CHECK (quantity > 0),
    unit_price decimal(10, 2) NOT NULL,
    PRIMARY KEY (order_id, line_no),
    CONSTRAINT order_lines_order_fk FOREIGN KEY (order_id) REFERENCES orders (id) ON DELETE CASCADE
) WITHOUT ROWID;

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

CREATE TRIGGER customer_orders_close
INSTEAD OF DELETE ON customer_orders
BEGIN
    UPDATE orders SET status = 'closed' WHERE id = OLD.order_id;
END;

CREATE TRIGGER orders_touch_updated_at
BEFORE UPDATE OF status ON orders
FOR EACH ROW
WHEN NEW.status <> OLD.status
BEGIN
    UPDATE orders SET updated_at = CURRENT_TIMESTAMP, touched = touched + 1 WHERE id = OLD.id;
END;

CREATE TABLE "Mixed Case ""Quoted"" `Table`" (
    "Id" int NOT NULL PRIMARY KEY,
    "select" text,
    "with space" text,
    "semi;colon--" text
);

INSERT INTO "Mixed Case ""Quoted"" `Table`" VALUES (1, 'reserved word', 'space', 'hostile');

CREATE TABLE "café_menü" (
    id int NOT NULL PRIMARY KEY,
    "naïve_name" text,
    "日本語" text
);

INSERT INTO "café_menü" VALUES (1, 'crème brûlée', 'こんにちは');

CREATE TABLE big_table (
    id integer PRIMARY KEY,
    label varchar(20) NOT NULL,
    amount decimal(10, 2) NOT NULL,
    created_at datetime NOT NULL
);

INSERT INTO big_table (id, label, amount, created_at)
WITH RECURSIVE numbers (n) AS (
    SELECT 1 UNION ALL SELECT n + 1 FROM numbers WHERE n < 100000
)
SELECT n, 'row ' || n, (n % 1000) / 10.0, datetime('2026-01-01 00:00:00', n || ' seconds')
FROM numbers;

ANALYZE big_table;
