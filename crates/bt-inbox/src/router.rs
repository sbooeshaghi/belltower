//! In-process bridge for the OpenSci HTTPS router. The journal has no Python dependency
//! when tested on its own. A single connection belongs to one router and issuer.
use pyo3::{
    exceptions::{PyRuntimeError, PyValueError},
    prelude::*,
};
use rusqlite::Connection;
use std::sync::Mutex;

#[pyclass(frozen)]
struct Inbox(Mutex<Connection>);

#[pymethods]
impl Inbox {
    #[new]
    fn new(path: &str, issuer: &str) -> PyResult<Self> {
        let db = Connection::open(path).map_err(storage)?;
        db.execute_batch("PRAGMA trusted_schema=OFF;
            PRAGMA foreign_keys=ON;
            PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS inbox_issuer (id INTEGER PRIMARY KEY CHECK(id=1), origin TEXT NOT NULL) STRICT;").map_err(storage)?;
        db.execute("INSERT OR IGNORE INTO inbox_issuer VALUES(1,?)", [issuer])
            .map_err(storage)?;
        let origin: String = db
            .query_row("SELECT origin FROM inbox_issuer WHERE id=1", [], |row| {
                row.get(0)
            })
            .map_err(storage)?;
        if origin != issuer {
            return Err(PyRuntimeError::new_err("Inbox belongs to another issuer"));
        }
        let mut db = db;
        super::init(&mut db).map_err(storage)?;
        Ok(Self(Mutex::new(db)))
    }

    fn execute(
        &self,
        py: Python<'_>,
        subject: &str,
        name: &str,
        request: &str,
    ) -> PyResult<(String, Vec<String>)> {
        py.detach(|| {
            let command =
                serde_json::from_str(request).map_err(|_| PyValueError::new_err("invalid"))?;
            let mut db = self
                .0
                .lock()
                .map_err(|_| PyRuntimeError::new_err("unavailable"))?;
            let (result, changed) =
                super::handle(&mut db, subject, name, command).map_err(PyValueError::new_err)?;
            Ok((result.to_string(), changed.into_iter().collect()))
        })
    }
}

fn storage(_: rusqlite::Error) -> PyErr {
    PyRuntimeError::new_err("Cannot initialize the OpenSci message database")
}

#[pymodule]
fn bt_inbox(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<Inbox>()
}
