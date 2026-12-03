-- A custom connection reaches exactly one host: the one its sign-in is sent
-- to and the person confirms. Its token URL must be on that host too, which
-- the service checks. No connection exists outside development yet.
ALTER TABLE custom_connections
    ADD CONSTRAINT custom_connections_one_host CHECK (cardinality(hosts) = 1);
