-- Runs once when the fixture starts. Larkspur Cycles is fictional; see ../README.md.
CREATE ROLE larkspur WITH LOGIN PASSWORD 'larkspur-demo-only';
CREATE DATABASE larkspur_staging OWNER larkspur;
CREATE DATABASE larkspur_production OWNER larkspur;

\connect larkspur_staging
SET ROLE larkspur;
\i /larkspur/common.sql
\i /larkspur/staging.sql
RESET ROLE;

\connect larkspur_production
SET ROLE larkspur;
\i /larkspur/common.sql
\i /larkspur/production.sql
RESET ROLE;
