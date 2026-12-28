-- larkspur_production only, after common.sql.

-- Schema Compare: staging widened parts.stock to integer; production still has smallint.
ALTER TABLE parts ALTER COLUMN stock TYPE smallint;

-- Data Compare: the test booking 4824 never reached production, and 4825 was repriced at pickup.
DELETE FROM repair_jobs WHERE order_id = 4824;
DELETE FROM orders WHERE id = 4824;
UPDATE orders SET total = 50.00, notes = 'Price corrected at pickup' WHERE id = 4825;
