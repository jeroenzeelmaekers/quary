SET NAMES utf8mb4;

CREATE TABLE every_type (
    id bigint NOT NULL AUTO_INCREMENT PRIMARY KEY,
    tiny_int tinyint,
    small_int smallint,
    medium_int mediumint,
    int_col int,
    big_int bigint,
    unsigned_big bigint unsigned,
    decimal_col decimal(12, 4),
    float_col float,
    double_col double,
    bit_col bit(8),
    bool_col boolean,
    char_col char(4),
    varchar_col varchar(40),
    tiny_text tinytext,
    text_col text,
    medium_text mediumtext,
    long_text longtext,
    binary_col binary(4),
    varbinary_col varbinary(16),
    blob_col blob,
    date_col date,
    time_col time(6),
    datetime_col datetime(6),
    timestamp_col timestamp(6) NULL,
    year_col year,
    json_col json,
    enum_col enum('sad', 'ok', 'happy'),
    set_col set('red', 'green', 'blue'),
    point_col point,
    uuid_col uuid,
    inet6_col inet6
) DEFAULT CHARSET = utf8mb4;

INSERT INTO every_type (
    tiny_int, small_int, medium_int, int_col, big_int, unsigned_big, decimal_col, float_col, double_col,
    bit_col, bool_col, char_col, varchar_col, tiny_text, text_col, medium_text, long_text, binary_col,
    varbinary_col, blob_col, date_col, time_col, datetime_col, timestamp_col, year_col, json_col, enum_col,
    set_col, point_col, uuid_col, inet6_col
) VALUES
    (
        -128, -32768, -8388608, -2147483648, -9223372036854775808, 0, -12345678.1234, -1.5, -2.25,
        b'10101010', false, 'ab', 'O''Brien', 'tiny', 'line one\nline two', 'medium', 'long', X'00FF',
        X'', X'DEADBEEF', '2026-01-31', '23:59:59.123456', '2026-01-31 23:59:59.123456',
        '2026-01-31 23:59:59.123456', 2026, '{"a": [1, 2]}', 'sad', 'red,blue', ST_GeomFromText('POINT(1.5 -2.5)'),
        '00000000-0000-0000-0000-000000000001', '::1'
    ),
    (
        127, 32767, 8388607, 2147483647, 9223372036854775807, 18446744073709551615, 99999999.9999, 3.4e38,
        1.7e308, b'00000000', true, 'wxyz', 'émoji 🦀', '', '', '', '', X'00000000', X'', X'',
        '1000-01-01', '-838:59:59', '1000-01-01 00:00:00', '1970-01-01 00:00:01', 1901, '"text"', 'happy',
        '', ST_GeomFromText('POINT(0 0)'), 'ffffffff-ffff-ffff-ffff-ffffffffffff', '2001:db8::1'
    ),
    (
        NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
        NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL
    );

CREATE TABLE event_log (
    logged_at datetime(6) NOT NULL,
    level varchar(10) NOT NULL,
    message text
) DEFAULT CHARSET = utf8mb4;

INSERT INTO event_log (logged_at, level, message) VALUES
    ('2026-01-01 00:00:00', 'info', 'started'),
    ('2026-01-01 00:00:00', 'info', 'started'),
    ('2026-01-01 00:00:01', 'warn', NULL);

CREATE TABLE customers (
    id bigint NOT NULL AUTO_INCREMENT PRIMARY KEY,
    name varchar(100) NOT NULL,
    email varchar(200) NOT NULL UNIQUE
) DEFAULT CHARSET = utf8mb4;

CREATE TABLE orders (
    id bigint NOT NULL AUTO_INCREMENT PRIMARY KEY,
    customer_id bigint NOT NULL,
    status varchar(20) NOT NULL DEFAULT 'open',
    updated_at datetime(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    CONSTRAINT orders_customer_fk FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE CASCADE
) DEFAULT CHARSET = utf8mb4;

CREATE TABLE order_lines (
    order_id bigint NOT NULL,
    line_no int NOT NULL,
    product varchar(100) NOT NULL,
    quantity int NOT NULL CHECK (quantity > 0),
    unit_price decimal(10, 2) NOT NULL,
    PRIMARY KEY (order_id, line_no),
    CONSTRAINT order_lines_order_fk FOREIGN KEY (order_id) REFERENCES orders (id) ON DELETE CASCADE
) DEFAULT CHARSET = utf8mb4;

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

CREATE TABLE order_totals_materialized (
    order_id bigint NOT NULL PRIMARY KEY,
    total decimal(20, 2) NOT NULL,
    line_count int NOT NULL
);

DELIMITER $$

CREATE PROCEDURE refresh_order_totals()
MODIFIES SQL DATA
BEGIN
    DELETE FROM order_totals_materialized;
    INSERT INTO order_totals_materialized (order_id, total, line_count)
    SELECT order_id, sum(quantity * unit_price), count(*) FROM order_lines GROUP BY order_id;
END$$

CREATE FUNCTION order_total(wanted bigint) RETURNS decimal(20, 2)
READS SQL DATA
BEGIN
    RETURN (SELECT coalesce(sum(quantity * unit_price), 0) FROM order_lines WHERE order_id = wanted);
END$$

CREATE TRIGGER orders_touch_updated_at
BEFORE UPDATE ON orders
FOR EACH ROW
BEGIN
    SET NEW.updated_at = CURRENT_TIMESTAMP(6);
END$$

DELIMITER ;

CALL refresh_order_totals();

CREATE TABLE `Mixed Case "Quoted" ``Table``` (
    `Id` int NOT NULL PRIMARY KEY,
    `select` text,
    `with space` text,
    `semi;colon--` text
) DEFAULT CHARSET = utf8mb4;

INSERT INTO `Mixed Case "Quoted" ``Table``` VALUES (1, 'reserved word', 'space', 'hostile');

CREATE TABLE `café_menü` (
    id int NOT NULL PRIMARY KEY,
    `naïve_name` text,
    `日本語` text
) DEFAULT CHARSET = utf8mb4;

INSERT INTO `café_menü` VALUES (1, 'crème brûlée', 'こんにちは');

CREATE TABLE big_table (
    id bigint NOT NULL PRIMARY KEY,
    label varchar(20) NOT NULL,
    amount decimal(10, 2) NOT NULL,
    created_at datetime NOT NULL
);

INSERT INTO big_table (id, label, amount, created_at)
WITH digits AS (
    SELECT 0 AS d UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4
    UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7 UNION ALL SELECT 8 UNION ALL SELECT 9
),
numbers AS (
    SELECT a.d + 10 * b.d + 100 * c.d + 1000 * e.d + 10000 * f.d + 1 AS n
    FROM digits a, digits b, digits c, digits e, digits f
)
SELECT n, concat('row ', n), (n % 1000) / 10, TIMESTAMP '2026-01-01 00:00:00' + INTERVAL n SECOND
FROM numbers;

ANALYZE TABLE big_table;

GRANT ALL ON `quary\_conformance%`.* TO quary;
