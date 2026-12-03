# jbj-license

Makes the signing keys and issues JBJ licence files (`.jbjlic`). It is never shipped with
the app. Run it from the repository root (it reads and updates
`src-tauri/src/licence_keys.rs`).

```sh
cargo build --release --manifest-path tools/jbj-license/Cargo.toml
alias jbj-license=tools/jbj-license/target/release/jbj-license
```

## 1. Keys (once)

```sh
jbj-license keygen --kid k1 --out ~/JBJ-licenze/chiavi/jbj-k1.key   # key in use
jbj-license keygen --kid k2 --out ~/JBJ-licenze/chiavi/jbj-k2.key   # reserve key
```

Each command asks for a passphrase (at least 12 characters), writes the private key
**encrypted** to `--out` and adds the public key to `src-tauri/src/licence_keys.rs`. Commit
that file and rebuild JBJ: only builds that contain a key can verify licences (CI refuses to
build installers without one).

- Keep the private keys **outside the repository**, never in GitHub secrets (CI does not
  need them).
- Make two offline backups of each key file and of its passphrase (for example a USB key
  kept elsewhere and a sealed paper copy of the passphrase).
- Keep `k2` apart and never use it: if `k1` is lost or stolen, sign with `k2` (already in
  every installed JBJ) and remove `k1` from `licence_keys.rs` in the next release.

## 2. Issue a licence

```sh
jbj-license issue --key ~/JBJ-licenze/chiavi/jbj-k1.key \
  --id JBJ-2026-0001 \
  --company "Tipografia Rossi S.r.l." --vat IT01234567890 \
  --from 2026-12-01 --until 2027-11-30 \
  --registry ~/JBJ-licenze/registro.csv \
  --out ~/JBJ-licenze/emesse/JBJ-2026-0001.jbjlic
```

- `--from` / `--until`: first and last day, Italian time, **both included**. No grace
  period: the licence ends at midnight after `--until`.
- `--perpetual` instead of `--until`: a **perpetual licence** with no end, covering the JBJ
  versions released up to the end of `--updates-until` (default: one year from `--from`, e.g.
  `--from 2026-12-02` → updates until 2027-12-01). Later versions refuse it; the earlier ones
  keep working forever. To renew the updates, issue a new perpetual licence (new id) with a
  later `--updates-until`.
- `--also "Name|VAT"`: another company of the group named in the order (repeatable).
- `--trial`: a trial licence (give it a short validity, e.g. 30 days).
- Provisional licence before payment: an ordinary licence with a short `--until`, then the
  annual one at payment.
- Renewal: a new id with the next period; the customer can install it before the old one
  ends.

Every issued file is verified again with the app's public keys before it is written. Keep
the register and the issued files outside the repository (they hold customer data).

### Master licence (the licensor's own, for development)

A master licence has no end, works with every version and only on the computers it names,
so the developer never installs a licence again. On the development computer:

```sh
jbj-license issue --key <key file> --id JBJ-MASTER-0001 \
  --company "<licensor>" --vat <VAT number> \
  --from <first day> --master --this-machine --out <file>.jbjlic
```

then install it once (drag it onto JBJ). For another computer, run `jbj-license machine-code`
there (or read *Computer code* in JBJ › Settings › Licence) and add
`--machine XXXX-XXXX-XXXX-XXXX` (repeatable) instead of, or with, `--this-machine`. The code is
derived one-way from the system's own identifier (macOS hardware UUID, Windows MachineGuid,
Linux machine-id): it changes only if the system is reinstalled (Windows, Linux) or the
logic board is replaced (Mac). Never give a master licence to a customer.

## 3. Check a file

```sh
jbj-license verify JBJ-2026-0001.jbjlic
```

`JBJ_LICENSE_PASSPHRASE` replaces the prompt in scripts and tests only.
