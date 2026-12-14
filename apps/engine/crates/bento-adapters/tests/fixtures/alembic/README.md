# Alembic catalog fixtures (frozen)

These files are frozen: `<revision>.sql` is a catalog at each Alembic revision 0001..0016 as the former Python app
left it (schema and seed rows), and `src/db/migrations/*.sql` are the SQL steps `alembic upgrade` ran. Both were
generated once by the Python scripts that used to live here and are never regenerated; edit them only to fix a proven
mismatch with a real install. `src/db/migrations_tests.rs` upgrades every one of them in place to the head schema.

Revisions from 0017 on have no Alembic: each fixture is the previous one plus its step, written by hand, with the
same table text as the step and `src/db/schema.sql` (the tests compare `sqlite_master` byte for byte).
