# Adapter MySQL

Adapter oficial do pongate para consultar e gravar em MySQL ou MariaDB a
partir do script. Traz a tag `<mysql>`: o corpo é o comando SQL, os
valores vão em `p1`, `p2`... (`?` no comando) e o resultado volta em JSON.
Nenhum banco vem liberado: o admin libera cada um depois de instalar.

```bash
pongate adapter install mysql
pongate adapter allow mysql --db 10.0.0.5:3306 --secret banco-noc
PONGATE_PASSWORD='S3nha-do-banco' pongate credential add banco-noc -u coleta
```

```xml
<mysql url="mysql://10.0.0.5:3306/inventario" credential="banco-noc"
       p1="{{ device.name }}" as="clientes">
  SELECT nome, vlan FROM clientes WHERE olt = ?
</mysql>
```

Receita em [`examples/`](examples). Documentação completa no
[README do pongate](../../README.md#adapter-mysql).

## Compilar

```bash
rustup target add wasm32-wasip2
cargo test
cd .. && ./build-catalog.sh mysql   # compila e atualiza bins/pongate/catalog
```

```powershell
rustup target add wasm32-wasip2
cargo test
cargo build --release --target wasm32-wasip2
Copy-Item target\wasm32-wasip2\release\pongate_adapter_mysql.wasm adapter.wasm
# depois copie pongate-adapter.toml e adapter.wasm para ..\..\bins\pongate\catalog\mysql
```

## O que foi validado

Os testes do pongate rodam contra um MySQL 8.4 de verdade (no CI e
localmente com `PONGATE_TEST_MYSQL`): criar tabela, gravar com
parâmetros, consultar com limite, tipos (`DECIMAL`, `DATETIME`, `JSON`),
credencial do cofre, senha na URL e no atributo, banco não liberado e
senha fora do histórico. MariaDB usa o mesmo protocolo, mas não está no CI.
