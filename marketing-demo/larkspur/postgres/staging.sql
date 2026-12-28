-- larkspur_staging only, after common.sql. Staging runs ahead of production.

-- Schema Compare: a column production does not have yet.
ALTER TABLE customers ADD COLUMN preferred_contact text CHECK (preferred_contact IN ('email', 'phone', 'text'));
UPDATE customers SET preferred_contact = (ARRAY['email', 'phone', 'text'])[id % 3 + 1] WHERE id % 4 <> 0;

-- Data Compare: 4824 is a test booking that exists only here; 4826 was booked in production after this copy.
UPDATE orders SET notes = 'Test booking from the new till' WHERE id = 4824;
DELETE FROM repair_jobs WHERE order_id = 4826;
DELETE FROM orders WHERE id = 4826;
