# data

The eqdb database as it stood when the site went offline on January 1, 2027.

    gunzip -c eqdb.sql.gz | sqlite3 eqdb.sqlite

`schema.sql` is the schema alone. `tools/make-archive-dump.py` made both;
the top-level README says what it left out and whose data this is.
