# SNMP examples

These examples use SNMPv1/v2c community authentication. It is not a username
and password login, and SNMPv3 credentials are not supported. Each `.pg` file
has a `community="CHANGE-ME"` attribute. Replace it with the device's
community. This is convenient for local examples, but the value is plain text
in the script: do not commit a real community to source control or share the
file. For shared or production use, prefer a vault credential instead.

Replace `192.0.2.10` with the device's address. Update the adapter manifest's
`permissions.net` to the same destination before installing it, and grant the
adapter network permission:

```powershell
pongate adapter allow snmp --net 192.0.2.10:161
pongate device add router-lab --host 192.0.2.10 --kind router
pongate run adapters/snmp/examples/01-system-description.pg --device router-lab
```

The manifest's `permissions.net` and the installed adapter's `--net` grant are
still required even when the community comes from the script. Examples:

1. `01-system-description.pg` gets `sysDescr.0`.
2. `02-uptime.pg` reads `sysUpTime.0` with SNMPv2c.
3. `03-next-interface.pg` uses GET-NEXT near the interface-name table.
4. `04-interface-names.pg` walks the interface-name column.
5. `05-interface-counters.pg` performs a bounded SNMPv2c bulk walk.

`walk` supports v1 and v2c. `bulk-walk` requires v2c. Keep the network grant
as narrow as possible and use read-only communities unless writes are needed.

For vault-based auth, create a community with
`pongate credential add snmp-lab --type snmp-community`, grant it with
`pongate adapter allow snmp --net 192.0.2.10:161 --secret snmp-lab`, and
remove the block's `community` attribute. Bind it to the device's SNMP
protocol credential, or select it at run time with
`--credential-for snmp=snmp-lab`.
