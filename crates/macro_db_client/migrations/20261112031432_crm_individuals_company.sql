-- A team's "Individuals" company holds contacts whose email is on a personal
-- provider (gmail.com and the like), which can never be a domain-keyed CRM
-- company. One per team, created on first use; it has no crm_domains row.
-- Contacts still reach their team through crm_companies.team_id, so access,
-- hiding and listing work unchanged for them.
SET lock_timeout = '5s';

ALTER TABLE crm_companies
    ADD COLUMN kind TEXT NOT NULL DEFAULT 'company';

ALTER TABLE crm_companies
    ADD CONSTRAINT crm_companies_kind_check CHECK (kind IN ('company', 'individuals')) NOT VALID;

ALTER TABLE crm_companies VALIDATE CONSTRAINT crm_companies_kind_check;

CREATE UNIQUE INDEX crm_companies_one_individuals_per_team
    ON crm_companies (team_id)
    WHERE kind = 'individuals';
