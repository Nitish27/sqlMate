--
-- PostgreSQL database dump
--

\restrict fptvQhvpEOYzxAxbG00Doyi2knPt3dfChyzRz1pMsVI4wIT7AXOfKERpHpCb41i

-- Dumped from database version 16.16
-- Dumped by pg_dump version 16.16

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

--
-- Name: dump_fixture; Type: SCHEMA; Schema: -; Owner: -
--

CREATE SCHEMA dump_fixture;


--
-- Name: bump(); Type: FUNCTION; Schema: dump_fixture; Owner: -
--

CREATE FUNCTION dump_fixture.bump() RETURNS trigger
    LANGUAGE plpgsql
    AS $$ BEGIN NEW.body := COALESCE(NEW.body, '') || ';'; RETURN NEW; END; $$;


--
-- Name: two(integer); Type: FUNCTION; Schema: dump_fixture; Owner: -
--

CREATE FUNCTION dump_fixture.two(x integer) RETURNS integer
    LANGUAGE sql
    BEGIN ATOMIC
 SELECT 1;
 SELECT
         CASE
             WHEN (x > 1) THEN 2
             ELSE 3
         END AS "case";
END;


SET default_tablespace = '';

SET default_table_access_method = heap;

--
-- Name: notes; Type: TABLE; Schema: dump_fixture; Owner: -
--

CREATE TABLE dump_fixture.notes (
    id integer NOT NULL,
    body text
);


--
-- Data for Name: notes; Type: TABLE DATA; Schema: dump_fixture; Owner: -
--

COPY dump_fixture.notes (id, body) FROM stdin;
1	it's fine; DROP TABLE public.dump_victim; --
2	line one\n-- line two\n\\.\nC:\\new\ttab
3	\N
4	$$ ; $$
\.


--
-- Name: notes notes_pkey; Type: CONSTRAINT; Schema: dump_fixture; Owner: -
--

ALTER TABLE ONLY dump_fixture.notes
    ADD CONSTRAINT notes_pkey PRIMARY KEY (id);


--
-- Name: notes notes_bump; Type: TRIGGER; Schema: dump_fixture; Owner: -
--

CREATE TRIGGER notes_bump BEFORE UPDATE ON dump_fixture.notes FOR EACH ROW EXECUTE FUNCTION dump_fixture.bump();


--
-- PostgreSQL database dump complete
--

\unrestrict fptvQhvpEOYzxAxbG00Doyi2knPt3dfChyzRz1pMsVI4wIT7AXOfKERpHpCb41i

