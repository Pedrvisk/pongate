# MySQL adapter direct connection example

This example intentionally puts connection details in the `.pg` block. Replace
`CHANGE-ME` and the host/database with your own values. The password will be
plain text in the file, so do not commit it or share the script. For shared or
production use, prefer a vault credential and adapter allowlist.

```xml
<mysql url="mysql://db.example.com:3306/inventory" user="collector" password="CHANGE-ME" p1="{{ device.name }}" limit="10" as="recent">
  SELECT id, status, checked_at
  FROM device_health
  WHERE device_name = ?
  ORDER BY checked_at DESC
</mysql>
<log>{{ recent.structured.count }} health record(s)</log>
```

The connection's `url`, `user`, and `password` are block attributes, so inline
credentials do not require a vault entry. The adapter still needs an allowlist
grant for the database host and port:

```powershell
pongate adapter allow mysql --db db.example.com:3306
pongate run adapters/mysql/examples/01-recent-health.pg --device olt-lab
```

For vault-based auth instead, create `noc-db` with
`pongate credential add noc-db -u collector`, grant it with
`pongate adapter allow mysql --db db.example.com:3306 --secret noc-db`, and
configure `url=mysql://db.example.com:3306/inventory credential=noc-db` using
`pongate adapter config mysql`. Remove inline `user` and `password` attributes
when using that credential.

The examples use illustrative tables (`device_health`, `maintenance_log`,
`interface_status`, `alarm_events`, and `device_inventory`). Create the tables
and grant the database user only the required `SELECT` or `INSERT` rights.
Every value supplied from Pongate is passed through a `?` parameter, never
interpolated into SQL.

1. `01-recent-health.pg` reads a bounded set of recent health records.
2. `02-maintenance-log.pg` inserts a maintenance note with bound values.
3. `03-interface-summary.pg` lists interfaces and iterates structured rows.
4. `04-alarm-counts.pg` groups alarms by status.
5. `05-firmware-check.pg` checks the latest known firmware record.

For SNMP examples, see [`../snmp/examples`](../../snmp/examples/README.md).
