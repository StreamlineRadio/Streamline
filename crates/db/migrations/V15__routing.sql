-- The routing of each layout: what its sound goes through and how that is connected.
--
-- A node is written as text everywhere: 'host:master', 'host:monitor', 'bus:<name>', 'node:<id>',
-- or the id of a module window. A module without a window goes by its module id.

-- Only the nodes that a layout has by itself: the named buses and the nodes such as a gain. The
-- master and the monitor are always there, and the windows are in module_instances.
CREATE TABLE graph_nodes (
    layout_id TEXT NOT NULL REFERENCES layouts (id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    kind TEXT NOT NULL,
    -- What the node is set to, as a JSON object.
    params TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (layout_id, id)
);

CREATE TABLE graph_edges (
    layout_id TEXT NOT NULL REFERENCES layouts (id) ON DELETE CASCADE,
    from_node TEXT NOT NULL,
    from_port TEXT NOT NULL,
    to_node TEXT NOT NULL,
    to_port TEXT NOT NULL,
    -- 'auto' for a connection that the app made, 'manual' for one of the user.
    origin TEXT NOT NULL CHECK (origin IN ('auto', 'manual')),
    -- What it goes into: 'input' for sound, 'sidechain' for a port that only listens.
    target_kind TEXT NOT NULL CHECK (target_kind IN ('input', 'sidechain')),
    PRIMARY KEY (layout_id, from_node, from_port, to_node, to_port)
);

-- The ports that the user connected by hand. The app leaves those alone, also one with nothing on
-- it.
CREATE TABLE graph_manual_ports (
    layout_id TEXT NOT NULL REFERENCES layouts (id) ON DELETE CASCADE,
    node TEXT NOT NULL,
    port TEXT NOT NULL,
    PRIMARY KEY (layout_id, node, port)
);
