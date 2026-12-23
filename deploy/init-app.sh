#!/usr/bin/env bash
(
  set -eu
  psql -v ON_ERROR_STOP=1 --username postgres --dbname postgres <<'SQL'
\getenv app_password APP_DB_PASSWORD
SELECT 'CREATE ROLE app LOGIN' WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname='app') \gexec
ALTER ROLE app PASSWORD :'app_password';
GRANT SELECT (id, name, country, locale, timezone, currency, week_start) ON company TO app;
GRANT UPDATE (locale, timezone, currency, week_start, updated_at) ON company TO app;
REVOKE DELETE, TRUNCATE ON brand_override FROM app;
GRANT SELECT (id, company_id, display_name, accent_colour, logo_png, logo_removed) ON brand_override TO app;
GRANT INSERT (id, created_by, company_id, display_name, accent_colour, logo_png, logo_removed) ON brand_override TO app;
GRANT UPDATE (display_name, accent_colour, logo_png, logo_removed, updated_at) ON brand_override TO app;
GRANT SELECT ON person, session, role, person_role, role_grant, plugin_state TO app;
GRANT SELECT ON person_capability, active_team_member TO app;
GRANT INSERT, UPDATE (enabled, updated_at) ON plugin_state TO app;
GRANT UPDATE (status, updated_at) ON person TO app;
-- Inviting a person inserts only these columns; everything else takes its default.
GRANT INSERT (id, created_by, company_id, name, email, status) ON person TO app;
-- Role cards and their grids: add a card, rename it, replace its grid, give or take a role.
GRANT INSERT (id, created_by, name) ON role TO app;
GRANT UPDATE (name, updated_at) ON role TO app;
GRANT INSERT (id, created_by, role_id, capability, scope), DELETE ON role_grant TO app;
GRANT INSERT (id, created_by, person_id, role_id) ON person_role TO app;
GRANT SELECT, INSERT, UPDATE, DELETE ON password_reset TO app;
-- Sign-in lockout counters (decision 0047): counters and a lock time per known person.
REVOKE ALL ON sign_in_lock FROM app;
GRANT SELECT (id, created_at, created_by, person_id, failures, window_started_at, locked_until, updated_at) ON sign_in_lock TO app;
GRANT INSERT (id, created_by, person_id, failures) ON sign_in_lock TO app;
GRANT UPDATE (failures, window_started_at, locked_until, updated_at) ON sign_in_lock TO app;
GRANT DELETE ON sign_in_lock TO app;
-- Outgoing email queue (decision 0045): the app queues a message, leases and settles it, and
-- the clean-up action removes old finished ones. It never rewrites who or what a message is for.
REVOKE ALL ON outbox_message FROM app;
GRANT SELECT (id, created_at, updated_at, created_by, company_id, recipient_id, template, payload_enc, state, attempts, lease, lease_until, next_attempt, last_error_code, sent_at) ON outbox_message TO app;
GRANT INSERT (id, created_by, company_id, recipient_id, template, payload_enc) ON outbox_message TO app;
GRANT UPDATE (payload_enc, state, attempts, lease, lease_until, next_attempt, last_error_code, sent_at, updated_at) ON outbox_message TO app;
GRANT DELETE ON outbox_message TO app;
GRANT UPDATE (password_hash, updated_at) ON credential TO app;
GRANT DELETE ON session TO app;
GRANT INSERT, UPDATE (updated_at) ON session TO app;
GRANT SELECT (person_id, password_hash, created_at, updated_at) ON credential TO app;
GRANT INSERT (id, created_by, person_id, password_hash) ON credential TO app;
GRANT INSERT (id, created_by, person_id, seed_enc, last_totp_step) ON totp TO app;
REVOKE ALL ON staff_invitation FROM app;
GRANT SELECT, DELETE ON staff_invitation TO app;
GRANT INSERT (person_id, message_id, created_by) ON staff_invitation TO app;
GRANT UPDATE (proof, seed_enc, expires_at) ON staff_invitation TO app;
GRANT SELECT (person_id, seed_enc, last_totp_step, created_at, updated_at), UPDATE (last_totp_step, updated_at) ON totp TO app;

GRANT SELECT (id, created_at, created_by, kind, subject, processed_at, attempts) ON event TO app;
-- Event history is append-only. The app may add references but cannot rewrite
-- a row or store a payload; erasure never edits history. See decision 0025.
REVOKE UPDATE, DELETE, TRUNCATE ON event FROM app;
GRANT SELECT (id, created_at, created_by, actor, action, subject, at) ON audit_entry TO app;
GRANT SELECT (id, name, manager_id, archived, created_at) ON team TO app;
GRANT SELECT (team_id, person_id, created_at) ON team_member TO app;
GRANT SELECT (id, created_by, name) ON "group" TO app;
GRANT SELECT (group_id, person_id, created_at) ON group_member TO app;
-- Groups: create and rename a group, add or remove a member. Group grants stay read-only here.
GRANT INSERT (id, created_by, name) ON "group" TO app;
GRANT UPDATE (name, updated_at) ON "group" TO app;
GRANT INSERT (id, created_by, group_id, person_id) ON group_member TO app;
REVOKE INSERT, UPDATE, TRUNCATE ON role_deny FROM app;
GRANT SELECT (role_id, capability, source, created_at) ON role_deny TO app;
-- Role-scoped plugin switches add and remove a `<plugin>.view` deny. The grant
-- script runs on every install and update, so upgrades pick this up.
GRANT INSERT (id, created_by, role_id, capability, source) ON role_deny TO app;
GRANT DELETE ON role_deny TO app;
GRANT SELECT (group_id, capability, scope, created_at) ON group_grant TO app;
GRANT SELECT (person_id, capability, scope, created_at) ON person_grant TO app;

GRANT SELECT (id, person_id, purpose, source, notice_version, given_at, withdrawn_at, anonymized_at) ON consent TO app;
GRANT INSERT ON consent TO app;
GRANT UPDATE (withdrawn_at, updated_at) ON consent TO app;

GRANT UPDATE (name, email, locale, created_by, anonymized_at) ON person TO app;
GRANT UPDATE (manager_id, updated_at) ON team TO app;
GRANT UPDATE (person_id, anonymized_at) ON consent TO app;
GRANT DELETE ON credential, totp, person_role, team_member, group_member, person_grant TO app;
GRANT SELECT (id, data_type, retention_days, enabled, in_force, legal_obligation, updated_at) ON retention_rule TO app;
GRANT INSERT ON retention_rule TO app;
GRANT UPDATE (retention_days, enabled, in_force, legal_obligation, updated_at) ON retention_rule TO app;
GRANT SELECT, INSERT ON retention_rule_revision TO app;
GRANT SELECT (
    id, company_id, data_type, name, purpose, lawful_basis,
    data_subject_categories, personal_data_categories, recipient_categories,
    transfer_details, transfer_safeguards, retention_data_type, retention_criteria,
    security_measures, enabled, controller_name, controller_contact, privacy_contact,
    processing_role, subprocessors, special_category_data,
    special_category_condition, consent_purpose, legitimate_interest_reference,
    reviewed_at, next_review_at, updated_at
) ON processing_activity TO app;
GRANT INSERT ON processing_activity TO app;
GRANT UPDATE (
    name, purpose, lawful_basis, data_subject_categories, personal_data_categories,
    recipient_categories, transfer_details, transfer_safeguards, retention_data_type,
    retention_criteria, security_measures, enabled, controller_name, controller_contact,
    privacy_contact, processing_role, subprocessors, special_category_data,
    special_category_condition, consent_purpose, legitimate_interest_reference,
    reviewed_at, next_review_at, updated_at
) ON processing_activity TO app;
GRANT SELECT, INSERT ON processing_activity_revision TO app;
-- Event deliveries and receipts (ADR 0032): the app role may record fan-out
-- state and company attribution without reading event.payload directly,
-- insert/update bounded delivery state, and append idempotent receipts.
GRANT SELECT (company_id, fanned_out_at) ON event TO app;
GRANT UPDATE (fanned_out_at, updated_at) ON event TO app;
REVOKE ALL ON event_delivery FROM app;
GRANT SELECT (
    id, created_at, updated_at, created_by, company_id, event_id, subscriber, plugin,
    status, attempts, lease_token, lease_expires_at, next_attempt_at, delivered_at,
    quarantined_at, error_code
) ON event_delivery TO app;
GRANT INSERT (id, created_by, company_id, event_id, subscriber, plugin) ON event_delivery TO app;
GRANT UPDATE (
    status, attempts, lease_token, lease_expires_at, next_attempt_at,
    delivered_at, quarantined_at, error_code, updated_at
) ON event_delivery TO app;
REVOKE ALL ON event_receipt FROM app;
GRANT SELECT (
    id, created_at, created_by, company_id, event_id, subscriber, delivery_id,
    action, subject, result
) ON event_receipt TO app;
GRANT INSERT (
    id, created_by, company_id, event_id, subscriber, delivery_id,
    action, subject, result
) ON event_receipt TO app;
GRANT EXECUTE ON FUNCTION event_delivery_payload(uuid, uuid) TO app;
GRANT INSERT (id, created_by, kind, subject) ON event TO app;
GRANT INSERT (payload) ON event TO app;
-- Scheduled delegations (decisions 0036 and 0037): the app records and revokes a
-- go-ahead, never deletes one and never edits what it covers.
REVOKE ALL ON scheduler_delegation FROM app;
GRANT SELECT (
    id, created_at, created_by, company_id, delegator, plugin, subject, revision,
    project_id, assignee_id, revoked_at
) ON scheduler_delegation TO app;
GRANT INSERT (
    id, created_by, company_id, delegator, plugin, subject, revision, project_id, assignee_id
) ON scheduler_delegation TO app;
GRANT UPDATE (revoked_at) ON scheduler_delegation TO app;
-- Attachment metadata (decisions 0034 and 0038): the app reserves, stages and marks ready,
-- never deletes a row and never rewrites who owns it, how big it is or when it was made.
REVOKE ALL ON file_object FROM app;
GRANT SELECT (
    id, created_at, created_by, company_id, size_bytes, detected_type, state, storage_key,
    ready_at
) ON file_object TO app;
GRANT INSERT (id, created_by, company_id, size_bytes) ON file_object TO app;
GRANT UPDATE (detected_type, state, storage_key, ready_at) ON file_object TO app;

-- Signed intake sources (decision 0043). The app never deletes a source; it is revoked, and
-- its sealed secret is never rewritten. Delivery records are removed only by the retention
-- clean-up action, once the owner has put a period in force.
REVOKE ALL ON intake_source, intake_delivery FROM app;
GRANT SELECT (id, created_by, company_id, plugin, kind, name, secret_sealed, revoked_at, created_at, updated_at) ON intake_source TO app;
GRANT INSERT (id, created_by, company_id, plugin, kind, name, secret_sealed) ON intake_source TO app;
GRANT UPDATE (revoked_at, updated_at) ON intake_source TO app;
GRANT SELECT (source_id, delivery_id, created_at) ON intake_delivery TO app;
GRANT INSERT (source_id, delivery_id) ON intake_delivery TO app;
-- Marketing permission and suppression (decision 0024). Permission rows are withdrawn, never
-- deleted; suppression rows are permanent, so the app may only add them.
REVOKE ALL ON marketing_permission, marketing_suppression FROM app;
GRANT SELECT (id, company_id, contact_kind, contact_id, entity_kind, channel, identifier_hash, basis, source, notice_version, given_at, withdrawn_at) ON marketing_permission TO app;
GRANT INSERT (id, created_by, company_id, contact_kind, contact_id, entity_kind, channel, identifier_hash, identifier_enc, basis, source, notice_version) ON marketing_permission TO app;
GRANT UPDATE (withdrawn_at, updated_at) ON marketing_permission TO app;
GRANT SELECT (id, company_id, channel, identifier_hash, reason, source, suppressed_at) ON marketing_suppression TO app;
GRANT INSERT (id, created_by, company_id, channel, identifier_hash, reason, source) ON marketing_suppression TO app;
GRANT DELETE ON intake_delivery TO app;
REVOKE UPDATE (file_quota_bytes) ON company FROM app;
GRANT SELECT (file_quota_bytes) ON company TO app;
-- Audit rows carry references only. The app role can insert the reference
-- columns and nothing else: `before` and `after` stay out of reach, and rows
-- cannot be changed or removed. See decision 0027.
REVOKE INSERT, UPDATE, DELETE, TRUNCATE ON audit_entry FROM app;
GRANT INSERT (id, created_by, actor_kind, actor, action, subject) ON audit_entry TO app;

-- Hold and erasure records are append-only: insert and read, never rewrite.
GRANT SELECT, INSERT ON person_hold TO app;
GRANT SELECT, INSERT ON person_erasure TO app;
GRANT SELECT, INSERT ON person_erasure_notification TO app;
-- Breach register: the app reads incidents and the read view, inserts incidents
-- without ever choosing the server timestamps, updates only the editable
-- columns (the original awareness time, first storage time and company are
-- fixed), and may only read and append revisions.
GRANT SELECT ON breach_incident, breach_incident_read TO app;
GRANT INSERT (
    id, created_by, company_id, aware_at_original, aware_at, incident_started_at,
    incident_ended_at, title, nature, description, systems_affected, data_categories,
    approx_data_subjects, approx_records, likely_consequences, containment, remediation,
    processing_role, controller_contact, privacy_contact, risk_assessment,
    authority_decision, authority_rationale, authority_notified_at, authority_reference,
    individuals_decision, individuals_rationale, individuals_notified_at,
    individuals_reference, status, owner_id, review_due_on, follow_ups
) ON breach_incident TO app;
GRANT UPDATE (
    aware_at, incident_started_at, incident_ended_at, title, nature, description,
    systems_affected, data_categories, approx_data_subjects, approx_records,
    likely_consequences, containment, remediation, processing_role, controller_contact,
    privacy_contact, risk_assessment, authority_decision, authority_rationale,
    authority_notified_at, authority_reference, individuals_decision,
    individuals_rationale, individuals_notified_at, individuals_reference, status,
    owner_id, review_due_on, follow_ups, updated_at
) ON breach_incident TO app;
GRANT SELECT, INSERT ON breach_incident_revision TO app;

-- Projects: each table is granted once it exists, because plugin migrations run before
-- this script on install and update. The app never deletes projects, and the server
-- sets created_at, so neither is granted. Members are replaced, so DELETE is allowed there.
DO $$
BEGIN
    IF to_regclass('public.projects_project') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON projects_project FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, owner_id, name, starts_on, ends_on, created_at, updated_at) ON projects_project TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, owner_id, name, starts_on, ends_on) ON projects_project TO app';
        EXECUTE 'GRANT UPDATE (name, starts_on, ends_on, updated_at) ON projects_project TO app';
    END IF;
    IF to_regclass('public.projects_member') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON projects_member FROM app';
        EXECUTE 'GRANT SELECT (id, project_id, person_id, created_at) ON projects_member TO app';
        EXECUTE 'GRANT INSERT (id, created_by, project_id, person_id) ON projects_member TO app';
        EXECUTE 'GRANT DELETE ON projects_member TO app';
    END IF;
    IF to_regclass('public.projects_task') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON projects_task FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, project_id, assignee_id, title, due_on, status, revision, created_at, updated_at) ON projects_task TO app';
        EXECUTE 'GRANT INSERT (id, created_by, project_id, assignee_id, title, due_on) ON projects_task TO app';
        EXECUTE 'GRANT UPDATE (assignee_id, title, due_on, status, revision, updated_at) ON projects_task TO app';
    END IF;
    IF to_regclass('public.projects_checklist_item') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON projects_checklist_item FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, task_id, title, done_at, done_by, created_at, updated_at) ON projects_checklist_item TO app';
        EXECUTE 'GRANT INSERT (id, created_by, task_id, title) ON projects_checklist_item TO app';
        EXECUTE 'GRANT UPDATE (done_at, done_by, updated_at) ON projects_checklist_item TO app';
    END IF;
    IF to_regclass('public.projects_comment') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON projects_comment FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, task_id, body, created_at) ON projects_comment TO app';
        EXECUTE 'GRANT INSERT (id, created_by, task_id, body) ON projects_comment TO app';
    END IF;
    IF to_regclass('public.projects_time_log') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON projects_time_log FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, task_id, person_id, worked_on, minutes, created_at) ON projects_time_log TO app';
        EXECUTE 'GRANT INSERT (id, created_by, task_id, person_id, worked_on, minutes) ON projects_time_log TO app';
    END IF;
    IF to_regclass('public.projects_attachment') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON projects_attachment FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, task_id, file_id, name, created_at, unlinked_at, unlinked_by) ON projects_attachment TO app';
        EXECUTE 'GRANT INSERT (id, created_by, task_id, file_id, name) ON projects_attachment TO app';
        EXECUTE 'GRANT UPDATE (unlinked_at, unlinked_by) ON projects_attachment TO app';
    END IF;
    IF to_regclass('public.finance_customer') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_customer FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, owner_id, name, email, address, country, vat_number, reverse_charge, created_at, updated_at) ON finance_customer TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, owner_id, name, email, address, country, vat_number, reverse_charge) ON finance_customer TO app';
        EXECUTE 'GRANT UPDATE (name, email, address, country, vat_number, reverse_charge, updated_at) ON finance_customer TO app';
    END IF;
    IF to_regclass('public.finance_estimate') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_estimate FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, owner_id, customer_id, currency, reverse_charge, status, valid_until, note, net_minor, vat_minor, gross_minor, created_at, updated_at) ON finance_estimate TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, owner_id, customer_id, currency, reverse_charge, valid_until, note, net_minor, vat_minor, gross_minor) ON finance_estimate TO app';
        EXECUTE 'GRANT UPDATE (customer_id, currency, reverse_charge, status, valid_until, note, net_minor, vat_minor, gross_minor, updated_at) ON finance_estimate TO app';
        EXECUTE 'REVOKE ALL ON finance_estimate_line FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, estimate_id, position, description, quantity_milli, unit_price_minor, vat_bp, net_minor, vat_minor, created_at) ON finance_estimate_line TO app';
        EXECUTE 'GRANT INSERT (id, created_by, estimate_id, position, description, quantity_milli, unit_price_minor, vat_bp, net_minor, vat_minor) ON finance_estimate_line TO app';
        EXECUTE 'GRANT DELETE ON finance_estimate_line TO app';
    END IF;
    IF to_regclass('public.finance_invoice') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_invoice FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, owner_id, customer_id, kind, status, estimate_id, credits_invoice_id, recurring_id, period_on, number, currency, reverse_charge, issued_on, due_on, note, bill_to, net_minor, vat_minor, gross_minor, created_at, updated_at) ON finance_invoice TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, owner_id, customer_id, kind, estimate_id, credits_invoice_id, recurring_id, period_on, currency, reverse_charge, due_on, note, net_minor, vat_minor, gross_minor) ON finance_invoice TO app';
        EXECUTE 'GRANT UPDATE (status, number, issued_on, due_on, note, bill_to, net_minor, vat_minor, gross_minor, updated_at) ON finance_invoice TO app';
        EXECUTE 'REVOKE ALL ON finance_invoice_line FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, invoice_id, position, description, quantity_milli, unit_price_minor, vat_bp, net_minor, vat_minor, created_at) ON finance_invoice_line TO app';
        EXECUTE 'GRANT INSERT (id, created_by, invoice_id, position, description, quantity_milli, unit_price_minor, vat_bp, net_minor, vat_minor) ON finance_invoice_line TO app';
        EXECUTE 'GRANT DELETE ON finance_invoice_line TO app';
    END IF;
    IF to_regclass('public.finance_recurring') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_recurring FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, owner_id, customer_id, currency, frequency, next_run_on, anchor_day, ends_on, active, due_in_days, note, created_at, updated_at) ON finance_recurring TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, owner_id, customer_id, currency, frequency, next_run_on, anchor_day, ends_on, active, due_in_days, note) ON finance_recurring TO app';
        EXECUTE 'GRANT UPDATE (customer_id, currency, frequency, next_run_on, anchor_day, ends_on, active, due_in_days, note, updated_at) ON finance_recurring TO app';
        EXECUTE 'REVOKE ALL ON finance_recurring_line FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, recurring_id, position, description, quantity_milli, unit_price_minor, vat_bp, created_at) ON finance_recurring_line TO app';
        EXECUTE 'GRANT INSERT (id, created_by, recurring_id, position, description, quantity_milli, unit_price_minor, vat_bp) ON finance_recurring_line TO app';
        EXECUTE 'GRANT DELETE ON finance_recurring_line TO app';
    END IF;
    IF to_regclass('public.finance_number_counter') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_number_counter FROM app';
        EXECUTE 'GRANT SELECT (company_id, kind, next_value) ON finance_number_counter TO app';
        EXECUTE 'REVOKE ALL ON FUNCTION finance_next_number(uuid, text) FROM PUBLIC';
        EXECUTE 'GRANT EXECUTE ON FUNCTION finance_next_number(uuid, text) TO app';
    END IF;
    IF to_regclass('public.finance_payment') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_payment FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, invoice_id, paid_on, amount_minor, method, reference, created_at) ON finance_payment TO app';
        EXECUTE 'GRANT INSERT (id, created_by, invoice_id, paid_on, amount_minor, method, reference) ON finance_payment TO app';
    END IF;
    IF to_regclass('public.finance_invoice_email') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_invoice_email FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, invoice_id, to_address, status, attempts, sent_at, error_code, message_id, created_at) ON finance_invoice_email TO app';
        EXECUTE 'GRANT INSERT (id, created_by, invoice_id, to_address) ON finance_invoice_email TO app';
    END IF;
    IF EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'finance_customer' AND column_name = 'erased_at') THEN
        EXECUTE 'GRANT SELECT (erased_at), UPDATE (erased_at) ON finance_customer TO app';
        EXECUTE 'GRANT UPDATE (to_address) ON finance_invoice_email TO app';
    END IF;
    IF EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'finance_invoice_email' AND column_name = 'kind') THEN
        EXECUTE 'GRANT SELECT (kind), INSERT (kind) ON finance_invoice_email TO app';
    END IF;
    IF to_regclass('public.finance_reminder') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_reminder FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, invoice_id, key, email_id, created_at) ON finance_reminder TO app';
        EXECUTE 'GRANT INSERT (id, created_by, invoice_id, key, email_id) ON finance_reminder TO app';
    END IF;
    IF to_regclass('public.finance_invoice_email') IS NOT NULL THEN
        EXECUTE 'GRANT UPDATE (status, attempts, sent_at, error_code, message_id) ON finance_invoice_email TO app';
    END IF;
    IF to_regclass('public.finance_invoice_overdue') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_invoice_overdue FROM app';
        EXECUTE 'GRANT SELECT (invoice_id, noted_at, created_by) ON finance_invoice_overdue TO app';
        EXECUTE 'GRANT INSERT (invoice_id, created_by) ON finance_invoice_overdue TO app';
    END IF;
    IF to_regclass('public.finance_retention_run') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON finance_retention_run FROM app';
        EXECUTE 'GRANT INSERT ON finance_retention_run TO app';
        EXECUTE 'GRANT DELETE ON finance_customer, finance_estimate, finance_invoice, finance_payment, finance_reminder, finance_invoice_email, finance_invoice_overdue TO app';
    END IF;
END
$$;

-- People: each table is granted once it exists. Sealed identity columns can be written
-- but only the actions read them; attendance, requests, links and documents are never
-- deleted by the app, and the server sets created_at, so neither is granted.
DO $$
BEGIN
    IF to_regclass('public.people_employee') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON people_employee FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, person_id, job_title, manager_id, country, start_date, end_date, id_number_enc, national_insurance_enc, created_at, updated_at) ON people_employee TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, person_id, job_title, manager_id, country, start_date) ON people_employee TO app';
        EXECUTE 'GRANT UPDATE (job_title, manager_id, country, start_date, end_date, id_number_enc, national_insurance_enc, updated_at) ON people_employee TO app';
    END IF;
    IF to_regclass('public.people_attendance') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON people_attendance FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, person_id, work_date, checked_in_at, checked_out_at, created_at) ON people_attendance TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, person_id, work_date, checked_in_at) ON people_attendance TO app';
        EXECUTE 'GRANT UPDATE (checked_out_at) ON people_attendance TO app';
    END IF;
    IF to_regclass('public.people_leave_type') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON people_leave_type FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, name, paid, default_days, created_at, updated_at) ON people_leave_type TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, name, paid, default_days) ON people_leave_type TO app';
        EXECUTE 'GRANT UPDATE (name, paid, default_days, updated_at) ON people_leave_type TO app';
    END IF;
    IF to_regclass('public.people_holiday') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON people_holiday FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, country, on_date, name, created_at) ON people_holiday TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, country, on_date, name) ON people_holiday TO app';
        EXECUTE 'GRANT DELETE ON people_holiday TO app';
    END IF;
    IF to_regclass('public.people_leave_balance') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON people_leave_balance FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, person_id, leave_type_id, year, allowance_days, created_at, updated_at) ON people_leave_balance TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, person_id, leave_type_id, year, allowance_days) ON people_leave_balance TO app';
        EXECUTE 'GRANT UPDATE (allowance_days, updated_at) ON people_leave_balance TO app';
    END IF;
    IF to_regclass('public.people_leave_request') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON people_leave_request FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, person_id, leave_type_id, starts_on, ends_on, days, status, decided_by, decided_at, created_at, updated_at) ON people_leave_request TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, person_id, leave_type_id, starts_on, ends_on, days) ON people_leave_request TO app';
        EXECUTE 'GRANT UPDATE (status, decided_by, decided_at, updated_at) ON people_leave_request TO app';
    END IF;
    IF to_regclass('public.people_approval_link') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON people_approval_link FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, request_id, approver_id, token_hash, expires_at, used_at, used_by, created_at) ON people_approval_link TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, request_id, approver_id, token_hash, expires_at) ON people_approval_link TO app';
        EXECUTE 'GRANT UPDATE (used_at, used_by) ON people_approval_link TO app';
    END IF;
    IF to_regclass('public.people_document') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON people_document FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, person_id, file_id, kind, name, created_at, unlinked_at, unlinked_by) ON people_document TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, person_id, file_id, kind, name) ON people_document TO app';
        EXECUTE 'GRANT UPDATE (unlinked_at, unlinked_by) ON people_document TO app';
    END IF;
END
$$;

-- Payroll: each table is granted once it exists. Salary and bank columns are sealed by the
-- application and written only by actions. Lines and exports are append only, and so are
-- inputs (changed only through their value) and runs (never deleted); the server sets
-- created_at, so it is not granted. Triggers refuse any change to a locked run as well.
DO $$
BEGIN
    IF to_regclass('public.payroll_pay_item') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON payroll_pay_item FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, name, label, kind, formula, position, active, created_at, updated_at) ON payroll_pay_item TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, name, label, kind, formula, position, active) ON payroll_pay_item TO app';
        EXECUTE 'GRANT UPDATE (label, kind, formula, active, updated_at) ON payroll_pay_item TO app';
    END IF;
    IF to_regclass('public.payroll_salary') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON payroll_salary FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, person_id, salary_enc, bank_account_enc, bank_sort_code_enc, created_at, updated_at) ON payroll_salary TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, person_id, salary_enc, bank_account_enc, bank_sort_code_enc) ON payroll_salary TO app';
        EXECUTE 'GRANT UPDATE (salary_enc, bank_account_enc, bank_sort_code_enc, updated_at) ON payroll_salary TO app';
    END IF;
    IF to_regclass('public.payroll_run') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON payroll_run FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, period, status, revision, stale, preparers, calculated_at, submitted_at, approved_by, approved_at, locked_by, locked_at, line_count, gross_total, deduction_total, net_total, created_at, updated_at) ON payroll_run TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, period, preparers) ON payroll_run TO app';
        EXECUTE 'GRANT UPDATE (status, revision, stale, preparers, calculated_at, submitted_at, approved_by, approved_at, locked_by, locked_at, line_count, gross_total, deduction_total, net_total, updated_at) ON payroll_run TO app';
        EXECUTE 'GRANT DELETE ON payroll_run TO app';
    END IF;
    IF to_regclass('public.payroll_run_input') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON payroll_run_input FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, run_id, person_id, name, value, created_at, updated_at) ON payroll_run_input TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, run_id, person_id, name, value) ON payroll_run_input TO app';
        EXECUTE 'GRANT UPDATE (value, updated_at) ON payroll_run_input TO app';
        EXECUTE 'GRANT DELETE ON payroll_run_input TO app';
    END IF;
    IF to_regclass('public.payroll_run_line') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON payroll_run_line FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, run_id, person_id, revision, workings_enc, created_at) ON payroll_run_line TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, run_id, person_id, revision, workings_enc) ON payroll_run_line TO app';
        EXECUTE 'GRANT DELETE ON payroll_run_line TO app';
    END IF;
    IF to_regclass('public.payroll_export') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON payroll_export FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, run_id, format, row_count, created_at) ON payroll_export TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, run_id, format, row_count) ON payroll_export TO app';
        EXECUTE 'GRANT DELETE ON payroll_export TO app';
    END IF;
    IF to_regclass('public.payroll_retention_erasure') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON payroll_retention_erasure FROM app';
        EXECUTE 'GRANT SELECT, INSERT ON payroll_retention_erasure TO app';
    END IF;
END
$$;

-- Leads pipelines, stages, sources and leads: granted once the tables exist. The app never deletes a
-- pipeline, source or lead; stages that are no longer listed are deleted, so DELETE is granted there.
DO $$
BEGIN
    IF to_regclass('public.leads_pipeline') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON leads_pipeline FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, name, last_assigned_to, created_at, updated_at) ON leads_pipeline TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, name) ON leads_pipeline TO app';
        EXECUTE 'GRANT UPDATE (name, last_assigned_to, updated_at) ON leads_pipeline TO app';
    END IF;
    IF to_regclass('public.leads_stage') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON leads_stage FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, pipeline_id, name, position, kind, created_at, updated_at) ON leads_stage TO app';
        EXECUTE 'GRANT INSERT (id, created_by, pipeline_id, name, position, kind) ON leads_stage TO app';
        EXECUTE 'GRANT UPDATE (name, position, kind, updated_at) ON leads_stage TO app';
        EXECUTE 'GRANT DELETE ON leads_stage TO app';
    END IF;
    IF to_regclass('public.leads_source') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON leads_source FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, name, created_at, updated_at) ON leads_source TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, name) ON leads_source TO app';
        EXECUTE 'GRANT UPDATE (name, updated_at) ON leads_source TO app';
    END IF;
    IF to_regclass('public.leads_lead') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON leads_lead FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, pipeline_id, stage_id, source_id, owner_id, name, email, phone, email_norm, phone_norm, status, next_follow_up_on, merged_into, erased_at, created_at, updated_at) ON leads_lead TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, pipeline_id, stage_id, source_id, owner_id, name, email, phone, email_norm, phone_norm, next_follow_up_on) ON leads_lead TO app';
        EXECUTE 'GRANT UPDATE (stage_id, owner_id, name, email, phone, email_norm, phone_norm, status, next_follow_up_on, merged_into, erased_at, updated_at) ON leads_lead TO app';
    END IF;
    IF to_regclass('public.leads_duplicate') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON leads_duplicate FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, lead_id, other_id, matched_on, created_at) ON leads_duplicate TO app';
        EXECUTE 'GRANT INSERT (id, created_by, lead_id, other_id, matched_on) ON leads_duplicate TO app';
    END IF;
    IF to_regclass('public.leads_intake_target') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON leads_intake_target FROM app';
        EXECUTE 'GRANT SELECT (intake_source_id, created_by, pipeline_id, lead_source_id, created_at, updated_at) ON leads_intake_target TO app';
        EXECUTE 'GRANT INSERT (intake_source_id, created_by, pipeline_id, lead_source_id) ON leads_intake_target TO app';
        EXECUTE 'GRANT UPDATE (pipeline_id, lead_source_id, updated_at) ON leads_intake_target TO app';
    END IF;
    IF to_regclass('public.leads_contact') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON leads_contact FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, lead_id, kind, note, happened_on, erased_at, created_at) ON leads_contact TO app';
        EXECUTE 'GRANT INSERT (id, created_by, lead_id, kind, note, happened_on) ON leads_contact TO app';
        EXECUTE 'GRANT UPDATE (note, erased_at) ON leads_contact TO app';
    END IF;
END
$$;

-- Reports digests: the schedule is edited in place and a digest is built once per period, then
-- only its status changes, and only through reports.digest_mark, reports.digest_email_queue and
-- the WhatsApp digest send.
-- The app never deletes either, so DELETE is not granted.
DO $$
BEGIN
    IF to_regclass('public.reports_digest_schedule') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON reports_digest_schedule FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, person_id, frequency, channel, send_at, enabled, created_at, updated_at) ON reports_digest_schedule TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, person_id, frequency, channel, send_at, enabled) ON reports_digest_schedule TO app';
        EXECUTE 'GRANT UPDATE (frequency, channel, send_at, enabled, updated_at) ON reports_digest_schedule TO app';
    END IF;
    IF to_regclass('public.reports_digest') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON reports_digest FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, schedule_id, period_start, period_end, counts, body, status, sent_at, outbox_message_id, created_at, updated_at) ON reports_digest TO app';
        EXECUTE 'GRANT INSERT (id, created_by, schedule_id, period_start, period_end, counts, body, status) ON reports_digest TO app';
        EXECUTE 'GRANT UPDATE (status, sent_at, outbox_message_id, updated_at) ON reports_digest TO app';
    END IF;
END
$$;

-- WhatsApp: the connection, templates, contacts and the conversation log. Nothing is deleted
-- by the app. The access token and the numbers are sealed, and only the worker opens them.
DO $$
BEGIN
    IF to_regclass('public.whatsapp_setting') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON whatsapp_setting FROM app';
        EXECUTE 'GRANT SELECT (company_id, created_by, phone_number_id, business_account_id, token_sealed, verify_token_hash, intake_source_id, mode, created_at, updated_at) ON whatsapp_setting TO app';
        EXECUTE 'GRANT INSERT (company_id, created_by, phone_number_id, business_account_id, token_sealed, verify_token_hash, intake_source_id, mode) ON whatsapp_setting TO app';
        EXECUTE 'GRANT UPDATE (phone_number_id, business_account_id, token_sealed, verify_token_hash, intake_source_id, mode, updated_at) ON whatsapp_setting TO app';
    END IF;
    IF to_regclass('public.whatsapp_template') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON whatsapp_template FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, name, language, category, body, param_count, status, created_at, updated_at) ON whatsapp_template TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, name, language, category, body, param_count, status) ON whatsapp_template TO app';
        EXECUTE 'GRANT UPDATE (category, body, param_count, status, updated_at) ON whatsapp_template TO app';
    END IF;
    IF to_regclass('public.whatsapp_contact') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON whatsapp_contact FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, phone_hash, phone_sealed, phone_tail, display_name, person_id, lead_id, last_inbound_at, created_at, updated_at) ON whatsapp_contact TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, phone_hash, phone_sealed, phone_tail, display_name, person_id) ON whatsapp_contact TO app';
        EXECUTE 'GRANT UPDATE (display_name, person_id, lead_id, last_inbound_at, updated_at) ON whatsapp_contact TO app';
    END IF;
    IF to_regclass('public.whatsapp_message') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON whatsapp_message FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, company_id, contact_id, direction, kind, template_id, body, template_params, provider_id, status, failure, attempts, next_attempt, lease_until, created_at, updated_at) ON whatsapp_message TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, contact_id, direction, kind, template_id, body, template_params, provider_id, status, next_attempt) ON whatsapp_message TO app';
        EXECUTE 'GRANT UPDATE (status, provider_id, failure, attempts, next_attempt, lease_until, updated_at) ON whatsapp_message TO app';
    END IF;
END
$$;

-- My Work duties and task projection: tables exist only once the my_work migrations
-- have run, so grant on first sight and on every later run. Rows are never deleted
-- by the app, and the server sets created_at/updated_at defaults, so neither is granted.
DO $$
BEGIN
    IF to_regclass('public.my_work_duty') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON my_work_duty FROM app';
        EXECUTE 'GRANT SELECT (id, created_by, assignee_id, title, cadence, weekday, month_day, starts_on, ends_on, created_at, updated_at) ON my_work_duty TO app';
        EXECUTE 'GRANT INSERT (id, created_by, assignee_id, title, cadence, weekday, month_day, starts_on, ends_on) ON my_work_duty TO app';
        EXECUTE 'GRANT UPDATE (assignee_id, title, cadence, weekday, month_day, starts_on, ends_on, updated_at) ON my_work_duty TO app';
        -- Destination and revision arrive with the third my_work migration (decision 0036).
        IF EXISTS (SELECT 1 FROM information_schema.columns
                   WHERE table_schema='public' AND table_name='my_work_duty' AND column_name='revision') THEN
            EXECUTE 'GRANT SELECT (project_id, revision) ON my_work_duty TO app';
            EXECUTE 'GRANT INSERT (project_id) ON my_work_duty TO app';
            EXECUTE 'GRANT UPDATE (project_id, revision) ON my_work_duty TO app';
        END IF;
    END IF;
    IF to_regclass('public.my_work_occurrence') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON my_work_occurrence FROM app';
        EXECUTE 'GRANT SELECT (duty_id, local_date, duty_revision, task_id, created_at) ON my_work_occurrence TO app';
        EXECUTE 'GRANT INSERT (duty_id, local_date, duty_revision, task_id) ON my_work_occurrence TO app';
    END IF;
    IF to_regclass('public.my_work_task_projection') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON my_work_task_projection FROM app';
        EXECUTE 'GRANT SELECT (company_id, task_id, revision, assignee_id, due_on, removed_at) ON my_work_task_projection TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, task_id, revision, assignee_id, due_on, removed_at) ON my_work_task_projection TO app';
        EXECUTE 'GRANT UPDATE (revision, assignee_id, due_on, removed_at, updated_at) ON my_work_task_projection TO app';
    END IF;
END
$$;

-- Automation: tables exist once the automation migrations have run. Rules are saved and
-- switched by the app; runs and dead letters are written as the worker runs rules. Nothing
-- is deleted, and the server sets created_at.
DO $$
BEGIN
    IF to_regclass('public.automation_rule') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON automation_rule FROM app';
        EXECUTE 'GRANT SELECT (id, created_at, updated_at, created_by, company_id, name, enabled, trigger_event, trigger_schedule, conditions, steps, revision) ON automation_rule TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, name, enabled, trigger_event, trigger_schedule, conditions, steps) ON automation_rule TO app';
        EXECUTE 'GRANT UPDATE (created_by, name, enabled, trigger_event, trigger_schedule, conditions, steps, revision, updated_at) ON automation_rule TO app';
    END IF;
    IF to_regclass('public.automation_run') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON automation_run FROM app';
        EXECUTE 'GRANT SELECT (id, created_at, updated_at, created_by, company_id, rule_id, trigger_key, status, outcome, error_code, failed_step) ON automation_run TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, rule_id, trigger_key) ON automation_run TO app';
        EXECUTE 'GRANT UPDATE (status, outcome, error_code, failed_step, updated_at) ON automation_run TO app';
    END IF;
    IF to_regclass('public.automation_dead_letter') IS NOT NULL THEN
        EXECUTE 'REVOKE ALL ON automation_dead_letter FROM app';
        EXECUTE 'GRANT SELECT (id, created_at, created_by, company_id, run_id, rule_id, error_code, dismissed_at, dismissed_by) ON automation_dead_letter TO app';
        EXECUTE 'GRANT INSERT (id, created_by, company_id, run_id, rule_id, error_code) ON automation_dead_letter TO app';
        EXECUTE 'GRANT UPDATE (dismissed_at, dismissed_by) ON automation_dead_letter TO app';
    END IF;
END
$$;

-- DPIA register: same shape as the breach register. The app never chooses the
-- server timestamps, updates only editable columns and appends revisions.
GRANT SELECT ON dpia_record, dpia_record_read TO app;
GRANT INSERT (
    id, created_by, company_id, activity_id, title, triggers_considered, triggers_present,
    screening_outcome, screening_rationale, purpose, necessity_proportionality, data_flows,
    risks_to_individuals, mitigations, residual_risk, dpo_consulted, dpo_advice, decision,
    decision_rationale, approved_by, approved_at, owner_id, review_due_on, status
) ON dpia_record TO app;
GRANT UPDATE (
    activity_id, title, triggers_considered, triggers_present, screening_outcome,
    screening_rationale, purpose, necessity_proportionality, data_flows,
    risks_to_individuals, mitigations, residual_risk, dpo_consulted, dpo_advice, decision,
    decision_rationale, approved_by, approved_at, owner_id, review_due_on, status, updated_at
) ON dpia_record TO app;
GRANT SELECT, INSERT ON dpia_record_revision TO app;
SQL
)
