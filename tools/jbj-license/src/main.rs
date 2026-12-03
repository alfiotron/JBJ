//! `jbj-license`: makes the signing keys and issues JBJ licence files (`.jbjlic`).
//!
//! The private key lives in a file encrypted with a passphrase (Argon2id + ChaCha20-Poly1305).
//! Keep it, and its backups, out of the repository. Every issued licence is verified again
//! with the same code and public keys the app uses before it is written.

use argon2::Argon2;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use clap::{Parser, Subcommand};
use ed25519_dalek::SigningKey;
use jbj_licence::{Company, End, Kind, PublicKey};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const BEGIN: &str = "// BEGIN JBJ PUBLIC KEYS";
const END: &str = "// END JBJ PUBLIC KEYS";
const DEFAULT_APP_KEYS: &str = "src-tauri/src/licence_keys.rs";

#[derive(Parser)]
#[command(name = "jbj-license", about = "Keys and licence files for JBJ")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once from the command line
enum Cmd {
    /// Creates a signing key pair: the private key encrypted with a passphrase, the public key
    /// added to the app.
    Keygen {
        /// Key id written in every licence it signs (k1 = in use, k2 = reserve).
        #[arg(long)]
        kid: String,
        /// Where to write the encrypted private key (outside the repository).
        #[arg(long)]
        out: PathBuf,
        /// The app's public key file to update.
        #[arg(long, default_value = DEFAULT_APP_KEYS)]
        app_keys: PathBuf,
    },
    /// Issues a licence file.
    Issue {
        /// Encrypted private key made by `keygen`.
        #[arg(long)]
        key: PathBuf,
        /// Licence id, unique per file (e.g. JBJ-2026-0001).
        #[arg(long)]
        id: String,
        /// Company name of the licensee.
        #[arg(long)]
        company: String,
        /// VAT number of the licensee (e.g. IT01234567890).
        #[arg(long)]
        vat: String,
        /// Another company of the group named in the order: "Name|VAT" (repeatable).
        #[arg(long = "also")]
        also: Vec<String>,
        /// First day of validity, Italian time (YYYY-MM-DD).
        #[arg(long)]
        from: String,
        /// Annual or trial licence: last day of validity, Italian time, included (YYYY-MM-DD).
        #[arg(long, conflicts_with_all = ["perpetual", "master"])]
        until: Option<String>,
        /// Evaluation licence instead of a bought one (with --until).
        #[arg(long, requires = "until")]
        trial: bool,
        /// Perpetual licence: no end, for the JBJ versions released until --updates-until.
        #[arg(long, conflicts_with = "master")]
        perpetual: bool,
        /// Perpetual licence: last day of the updates included (default: one year from --from).
        #[arg(long, requires = "perpetual")]
        updates_until: Option<String>,
        /// Master licence (the licensor's own, for development): no end, every version, only on
        /// the computers given with --machine / --this-machine.
        #[arg(long)]
        master: bool,
        /// Master licence: code of a computer (from `jbj-license machine-code` run on it); repeatable.
        #[arg(long = "machine", requires = "master")]
        machines: Vec<String>,
        /// Master licence: add this computer.
        #[arg(long, requires = "master")]
        this_machine: bool,
        /// Output file (default: <id>.jbjlic).
        #[arg(long)]
        out: Option<PathBuf>,
        /// CSV register of issued licences to append to (keep it out of the repository).
        #[arg(long)]
        registry: Option<PathBuf>,
        /// The app's public key file, used to verify the result.
        #[arg(long, default_value = DEFAULT_APP_KEYS)]
        app_keys: PathBuf,
    },
    /// Prints the code of this computer, for master licences.
    MachineCode,
    /// Verifies a licence file with the app's public keys and shows what it contains.
    Verify {
        file: PathBuf,
        #[arg(long, default_value = DEFAULT_APP_KEYS)]
        app_keys: PathBuf,
    },
}

/// Encrypted private key file.
#[derive(Serialize, Deserialize)]
struct KeyFile {
    jbj_signing_key: u32,
    kid: String,
    public: String,
    kdf: String,
    salt: String,
    nonce: String,
    ciphertext: String,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Cmd::Keygen { kid, out, app_keys } => keygen(&kid, &out, &app_keys),
        Cmd::Issue { key, id, company, vat, also, from, until, trial, perpetual, updates_until, master, mut machines, this_machine, out, registry, app_keys } => {
            let also = also.iter().map(|s| parse_company(s)).collect::<Result<Vec<_>, _>>()?;
            let (kind, end) = if master {
                if this_machine {
                    machines.push(jbj_licence::machine_code().ok_or("the code of this computer cannot be read")?);
                }
                if machines.is_empty() {
                    return Err("a master licence needs --this-machine or at least one --machine CODE".into());
                }
                (Kind::Master, End::Machines(machines))
            } else if perpetual {
                let updates = match updates_until {
                    Some(u) => u,
                    None => jbj_licence::one_year_later(&from).ok_or("--from is not a date (YYYY-MM-DD)")?,
                };
                (Kind::Perpetual, End::UpdatesUntil(updates))
            } else {
                let until = until.ok_or("give --until (annual or trial licence), --perpetual or --master")?;
                (if trial { Kind::Trial } else { Kind::Full }, End::Until(until))
            };
            issue(&key, &id, Company { name: company.trim().into(), vat: vat.trim().into() }, also, &from, end, kind, out, registry, &app_keys)
        }
        Cmd::MachineCode => {
            println!("{}", jbj_licence::machine_code().ok_or("the code of this computer cannot be read")?);
            Ok(())
        }
        Cmd::Verify { file, app_keys } => {
            let keys = read_app_keys(&app_keys)?;
            let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let lic = jbj_licence::verify(&text, &keys).map_err(|e| e.to_string())?;
            println!("VALID signature.");
            print_licence(&lic);
            Ok(())
        }
    }
}

fn parse_company(s: &str) -> Result<Company, String> {
    let (name, vat) = s.split_once('|').ok_or_else(|| format!("--also \"{s}\": write \"Name|VAT\""))?;
    Ok(Company { name: name.trim().into(), vat: vat.trim().into() })
}

fn passphrase(confirm: bool) -> Result<String, String> {
    // scripts and tests only: an interactive prompt keeps the passphrase out of the shell history
    if let Ok(p) = std::env::var("JBJ_LICENSE_PASSPHRASE") {
        return if confirm && p.chars().count() < 12 { Err("use a passphrase of at least 12 characters".into()) } else { Ok(p) };
    }
    let p = rpassword::prompt_password("Passphrase of the signing key: ").map_err(|e| e.to_string())?;
    if confirm {
        if p.chars().count() < 12 {
            return Err("use a passphrase of at least 12 characters".into());
        }
        let again = rpassword::prompt_password("Repeat the passphrase: ").map_err(|e| e.to_string())?;
        if again != p {
            return Err("the two passphrases differ".into());
        }
    }
    Ok(p)
}

fn derive(pass: &str, salt: &[u8]) -> Result<[u8; 32], String> {
    let mut key = [0u8; 32];
    Argon2::default().hash_password_into(pass.as_bytes(), salt, &mut key).map_err(|e| e.to_string())?;
    Ok(key)
}

fn keygen(kid: &str, out: &Path, app_keys: &Path) -> Result<(), String> {
    if !kid.chars().all(|c| c.is_ascii_alphanumeric()) || kid.is_empty() {
        return Err("the key id may contain only letters and digits".into());
    }
    if out.exists() {
        return Err(format!("{} already exists: never overwrite a signing key", out.display()));
    }
    let keys_src = std::fs::read_to_string(app_keys).map_err(|e| format!("{}: {e}", app_keys.display()))?;
    if read_keys_from(&keys_src)?.iter().any(|k| k.kid == kid) {
        return Err(format!("the app already has a key \"{kid}\""));
    }
    let pass = passphrase(true)?;
    let sk = SigningKey::generate(&mut OsRng);
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);
    let cipher = ChaCha20Poly1305::new(&derive(&pass, &salt)?.into());
    let ct = cipher.encrypt(Nonce::from_slice(&nonce), sk.to_bytes().as_slice()).map_err(|_| "encryption failed".to_string())?;
    let public = sk.verifying_key().to_bytes();
    let file = KeyFile {
        jbj_signing_key: 1,
        kid: kid.into(),
        public: B64.encode(public),
        kdf: "argon2id-v19-m19456-t2-p1".into(),
        salt: B64.encode(salt),
        nonce: B64.encode(nonce),
        ciphertext: B64.encode(ct),
    };
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(out).map_err(|e| format!("{}: {e}", out.display()))?;
    f.write_all(serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?.as_bytes()).map_err(|e| e.to_string())?;
    let line = format!("    PublicKey {{ kid: \"{kid}\", key: {public:?} }},");
    let updated = keys_src.replacen(END, &format!("{}\n    {END}", line.trim_start()), 1);
    if updated == keys_src {
        return Err(format!("marker \"{END}\" not found in {}", app_keys.display()));
    }
    std::fs::write(app_keys, updated).map_err(|e| e.to_string())?;
    println!("Private key (encrypted): {}", out.display());
    println!("Public key \"{kid}\" added to {}: rebuild JBJ to use it.", app_keys.display());
    println!("Now make two offline backups of the private key file and of the passphrase.");
    Ok(())
}

fn unlock(path: &Path) -> Result<(String, SigningKey), String> {
    let file: KeyFile = serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?).map_err(|e| format!("{}: not a JBJ signing key ({e})", path.display()))?;
    let b = |s: &str| B64.decode(s).map_err(|e| e.to_string());
    let pass = passphrase(false)?;
    let cipher = ChaCha20Poly1305::new(&derive(&pass, &b(&file.salt)?)?.into());
    let plain = cipher.decrypt(Nonce::from_slice(&b(&file.nonce)?), b(&file.ciphertext)?.as_slice()).map_err(|_| "wrong passphrase (or damaged key file)".to_string())?;
    let bytes: [u8; 32] = plain.try_into().map_err(|_| "damaged key file".to_string())?;
    let sk = SigningKey::from_bytes(&bytes);
    if B64.encode(sk.verifying_key().to_bytes()) != file.public {
        return Err("damaged key file: public key mismatch".into());
    }
    Ok((file.kid, sk))
}

#[allow(clippy::too_many_arguments)]
fn issue(key: &Path, id: &str, licensee: Company, also: Vec<Company>, from: &str, end: End, kind: Kind, out: Option<PathBuf>, registry: Option<PathBuf>, app_keys: &Path) -> Result<(), String> {
    let keys = read_app_keys(app_keys)?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("the licence id may contain letters, digits, - and _".into());
    }
    let out = out.unwrap_or_else(|| PathBuf::from(format!("{id}.{}", jbj_licence::EXTENSION)));
    if out.exists() {
        return Err(format!("{} already exists", out.display()));
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let lic = jbj_licence::new_licence(id, kind, licensee, also, from, end, now).map_err(|e| e.to_string())?;
    let (kid, sk) = unlock(key)?;
    let text = jbj_licence::sign(&lic, &kid, &sk).map_err(|e| e.to_string())?;
    // the same check the app does, with the app's keys
    let back = jbj_licence::verify(&text, &keys).map_err(|e| format!("the app would refuse this licence: {e} (is the key \"{kid}\" in {}?)", app_keys.display()))?;
    if back != lic {
        return Err("verification returned different data".into());
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(&out).and_then(|mut f| f.write_all(text.as_bytes())).map_err(|e| format!("{}: {e}", out.display()))?;
    if let Some(reg) = registry {
        upgrade_registry(&reg)?;
        let new = !reg.exists();
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&reg).map_err(|e| format!("{}: {e}", reg.display()))?;
        let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        if new {
            writeln!(f, "{REGISTRY_HEADER}").map_err(|e| e.to_string())?;
        }
        let also = lic.also_covers.iter().map(|c| format!("{}|{}", c.name, c.vat)).collect::<Vec<_>>().join("; ");
        writeln!(
            f,
            "{},{},{},{},{},{},{},{},{},{},{},{}",
            lic.issued_at,
            q(&lic.id),
            lic.kind.name(),
            q(&lic.licensee.name),
            q(&lic.licensee.vat),
            q(&also),
            lic.valid_from,
            lic.valid_until.as_deref().unwrap_or(""),
            q(&kid),
            q(&out.display().to_string()),
            lic.updates_until.as_deref().unwrap_or(""),
            q(&lic.machines.join("; "))
        )
        .map_err(|e| e.to_string())?;
    }
    println!("Licence written: {}", out.display());
    print_licence(&lic);
    Ok(())
}

const REGISTRY_HEADER: &str = "issued_at,id,kind,company,vat,also_covers,valid_from,valid_until,kid,file,updates_until,machines";
const REGISTRY_HEADER_V1: &str = "issued_at,id,kind,company,vat,also_covers,valid_from,valid_until,kid,file";

/// A register started before perpetual and master licences gets the two new columns in its
/// header (older rows simply leave them empty).
fn upgrade_registry(reg: &Path) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(reg) else { return Ok(()) };
    if let Some(rest) = text.strip_prefix(REGISTRY_HEADER_V1).filter(|r| r.starts_with('\n') || r.starts_with("\r\n")) {
        std::fs::write(reg, format!("{REGISTRY_HEADER}{rest}")).map_err(|e| format!("{}: {e}", reg.display()))?;
    }
    Ok(())
}

fn print_licence(l: &jbj_licence::Licence) {
    println!("  id:          {}", l.id);
    println!("  kind:        {}", l.kind.name());
    println!("  licensee:    {} ({})", l.licensee.name, l.licensee.vat);
    for c in &l.also_covers {
        println!("  also covers: {} ({})", c.name, c.vat);
    }
    match (&l.valid_until, &l.updates_until) {
        (Some(until), _) => println!("  valid:       {} to {} included (Italian time)", l.valid_from, until),
        (None, Some(updates)) => {
            println!("  valid:       from {} (Italian time), no end", l.valid_from);
            println!("  updates:     versions released until {updates} included");
        }
        _ => println!("  valid:       from {} (Italian time), no end, every version", l.valid_from),
    }
    for m in &l.machines {
        println!("  computer:    {m}");
    }
}

fn read_app_keys(path: &Path) -> Result<Vec<PublicKey>, String> {
    let src = std::fs::read_to_string(path).map_err(|e| format!("{}: {e} (run from the repository root or pass --app-keys)", path.display()))?;
    let keys = read_keys_from(&src)?;
    if keys.is_empty() {
        return Err(format!("no public key in {}: run `jbj-license keygen` first", path.display()));
    }
    Ok(keys)
}

/// Reads the `PublicKey { kid: "..", key: [..] }` lines between the markers of the app's file.
fn read_keys_from(src: &str) -> Result<Vec<PublicKey>, String> {
    let start = src.find(BEGIN).ok_or("begin marker not found in the app's key file")?;
    let end = src.find(END).ok_or("end marker not found in the app's key file")?;
    let mut keys = Vec::new();
    for line in src[start..end].lines().map(str::trim).filter(|l| l.starts_with("PublicKey")) {
        let kid = line.split('"').nth(1).ok_or("bad key line")?;
        let inner = line.split('[').nth(1).and_then(|s| s.split(']').next()).ok_or("bad key line")?;
        let bytes: Vec<u8> = inner.split(',').map(|b| b.trim().parse::<u8>()).collect::<Result<_, _>>().map_err(|e| e.to_string())?;
        let key: [u8; 32] = bytes.try_into().map_err(|_| "a key must have 32 bytes")?;
        keys.push(PublicKey { kid: Box::leak(kid.to_string().into_boxed_str()), key });
    }
    Ok(keys)
}
