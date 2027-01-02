-- The output that an encoder hears, written as in graph_edges. While that isn't in the active layout
-- the encoder hears the master.
ALTER TABLE encoder_configs ADD COLUMN input_node TEXT NOT NULL DEFAULT 'host:master';
ALTER TABLE encoder_configs ADD COLUMN input_port TEXT NOT NULL DEFAULT 'out';
