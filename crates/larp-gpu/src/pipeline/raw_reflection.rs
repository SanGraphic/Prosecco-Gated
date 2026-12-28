// Beer raw reflections, adapted from LMB v0.8.0 pipeline/host.rs and pipeline/dual.rs.
// Probe the final root after the root-budget retries, never a speculative layout.
use super::*;
use larp_shader::emit::{self, RrRaw};

pub(super) fn requested() -> bool {
    static PROBE: OnceLock<bool> = OnceLock::new();
    *PROBE.get_or_init(|| std::env::var("LARP_RR_RAW_PROBE").as_deref() == Ok("1"))
}

pub(super) fn check(pipeline: &BuiltPipeline) {
    let [stage] = pipeline.stages.as_slice() else { return };
    let Ok(id) = u64::from_str_radix(&stage.shader.hash, 16) else { return };
    if !emit::rr_raw(id) {
        return;
    }
    let hash = &stage.shader.hash;
    static HELPERS: OnceLock<Result<(), String>> = OnceLock::new();
    if let Err(reason) = HELPERS.get_or_init(check_helpers) {
        tracing::warn!(%hash, %reason, "RR raw probe: host passes unavailable");
        return;
    }
    // The material-mask replacement has its own bindings. Build an independent
    // root from the original translation, retaining the active replacement.
    let plain;
    let (stage, root) = if stage.translated().replaced {
        let Some(native) = BuiltPipeline::build(
            std::slice::from_ref(&stage.shader), None, false, true, LeanStages::None,
        ) else {
            tracing::warn!(%hash, "RR raw probe: no native root, stock retained");
            return;
        };
        plain = native;
        let [original] = plain.stages.as_slice() else { return };
        (original, &plain.root)
    } else {
        (stage, &pipeline.root)
    };
    match sibling(stage, root) {
        Ok(_) => tracing::info!(%hash, "RR raw probe: compatible compute pipeline, stock retained"),
        Err(reason) => tracing::warn!(%hash, %reason, "RR raw probe: refused, stock retained"),
    }
}

pub(super) fn sibling(stage: &Stage, root: &ID3D12RootSignature) -> Result<ID3D12PipelineState, String> {
    let stock = stage.translated();
    if stage.quad || stage.lean || stock.replaced {
        return Err("alternative or replacement bindings".into());
    }
    let code = stage.shader.dxil_bytes(false, stage.fallback).ok_or("missing stock DXIL")?;
    let candidate = crate::shader_cache::raw_reflection(&stage.shader.container, RrRaw { keep: crate::rrraw::state::boot_keep() })?;
    emit::rr_raw_abi(&stock.host, &candidate).map_err(|field| format!("binding mismatch: {field}"))?;
    if candidate.constant_reads != stock.host.constant_reads {
        return Err("constant read ranges differ".into());
    }
    if candidate.dxil.is_empty() || candidate.dxil.as_slice() == code.as_ref() {
        return Err("empty or unchanged DXIL".into());
    }
    compute(root, &candidate.dxil)
}

fn check_helpers() -> Result<(), String> {
    use windows::core::s;
    let device = &host().ok_or("missing device")?.device;
    macro_rules! shaders {
        ($($name:literal),+) => {
            [$(($name, include_str!(concat!("raw_reflection/", $name, ".hlsl")))),+]
        };
    }
    for (name, source) in shaders!("energy", "layers", "distance", "water", "glass", "specular_motion") {
        let text = source
            .replace("#include \"packing.hlsli\"", include_str!("raw_reflection/packing.hlsli"))
            .replace("#include \"surface.hlsli\"", include_str!("raw_reflection/surface.hlsli"));
        let bytecode = crate::host::compile(&text, s!("main"), s!("cs_5_1"))
            .map_err(|e| format!("{name}: {e}"))?;
        // SAFETY: the local compiled shader contains an embedded root signature.
        let root: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, &bytecode) }
            .map_err(|e| format!("{name}: {e}"))?;
        compute(&root, &bytecode).map_err(|e| format!("{name}: {e}"))?;
    }
    tracing::info!("RR raw probe: six host compute pipelines created");
    Ok(())
}

fn compute(root: &ID3D12RootSignature, bytes: &[u8]) -> Result<ID3D12PipelineState, String> {
    let device = &host().ok_or("missing device")?.device;
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
        CS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: bytes.as_ptr().cast(),
            BytecodeLength: bytes.len(),
        },
        ..Default::default()
    };
    // SAFETY: the root and candidate DXIL stay live until the synchronous call returns.
    let made = unsafe { emit::host::create_pipeline(PipelineDesc::Compute(device, &desc)) };
    drop(std::mem::ManuallyDrop::into_inner(desc.pRootSignature));
    made.map_err(|e| e.to_string())
}
