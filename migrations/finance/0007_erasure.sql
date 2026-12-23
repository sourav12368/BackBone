-- Erasure on request: a customer's own details are cleared, the issued invoices (which tax law
-- makes us keep, with the bill-to copy taken when they were issued) are not touched.
ALTER TABLE finance_customer ADD COLUMN erased_at timestamptz;
