# Database migrations

SQLx embeds migrations from this directory and applies pending migrations at backend startup.
The directory stays empty while [`schema.sql`](../schema.sql) defines the proof-of-concept schema.
Initialize a database from that file, and replace a development database when the file changes.
