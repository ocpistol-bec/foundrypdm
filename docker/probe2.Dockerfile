FROM debian:trixie-slim
COPY solidcraft-pdm/ /src/
RUN grep -n "pub mod revision" /src/crates/pdm-core/src/lib.rs | head -2; wc -c /src/crates/pdm-core/src/lib.rs /src/crates/pdm-core/src/revision.rs /src/crates/pdm-db/src/lib.rs; grep -c "pdm_core::revision" /src/crates/pdm-db/src/lib.rs
