#include <windows.h>
#include <d3d12.h>
#include <cmath>
#include <memory>
#include <algorithm>
#include "NRI.h"
#include "Extensions/NRIHelper.h"
#include "Extensions/NRIWrapperD3D12.h"
#include "NRD.h"

// Fail before using a null wrapper or descriptor, even in release builds.
#define NRD_INTEGRATION_ASSERT(expr, msg) do { if (!(expr)) throw msg; } while (0)
#include "NRDIntegration.hpp"

namespace {
constexpr nrd::Identifier id = 716;
struct Bridge {
    nrd::Integration integration;
    nrd::CommonSettings last{};
    ID3D12Device* device = nullptr;
    uint16_t width, height;
    uint32_t index = 0;
    bool poisoned = false;
};
bool sameDevice(ID3D12DeviceChild* object, ID3D12Device* device) {
    ID3D12Device* actual = nullptr;
    if (FAILED(object->GetDevice(IID_PPV_ARGS(&actual)))) return false;
    bool same = actual == device;
    actual->Release();
    return same;
}
}
#define API716 extern "C" __declspec(dllexport)
API716 void* __cdecl ProseccoReblurCreate716(ID3D12Device* device, unsigned w, unsigned h) noexcept {
    if (!device || !w || !h || w > 16384 || h > 16384) return nullptr;
    try {
        const auto* lib = nrd::GetLibraryDesc();
        if (lib->normalEncoding != nrd::NormalEncoding::R10_G10_B10_A2_UNORM ||
            lib->roughnessEncoding != nrd::RoughnessEncoding::LINEAR) return nullptr;
        auto b = std::make_unique<Bridge>();
        b->device = device;
        nrd::IntegrationCreationDesc desc{};
        desc.resourceWidth = b->width = uint16_t(w);
        desc.resourceHeight = b->height = uint16_t(h);
        desc.queuedFrameNum = 3;
        desc.autoWaitForIdle = false;
        nri::QueueFamilyD3D12Desc queue{};
        queue.queueType = nri::QueueType::GRAPHICS;
        queue.queueNum = 1;
        nri::DeviceCreationD3D12Desc wrapper{};
        wrapper.d3d12Device = device;
        wrapper.queueFamilies = &queue;
        wrapper.queueFamilyNum = 1;
        wrapper.disableNVAPIInitialization = true;
        wrapper.disableD3D12EnhancedBarriers = true;
        nrd::DenoiserDesc denoiser{id, nrd::Denoiser::REBLUR_SPECULAR};
        nrd::InstanceCreationDesc instance{};
        instance.denoisers = &denoiser;
        instance.denoisersNum = 1;
        if (b->integration.RecreateD3D12(desc, instance, wrapper) != nrd::Result::SUCCESS) return nullptr;
        nrd::ReblurSettings settings{};
        settings.maxAccumulatedFrameNum = 3;
        settings.maxFastAccumulatedFrameNum = 2;
        settings.maxStabilizedFrameNum = 3;
        settings.historyFixFrameNum = 1;
        settings.enableAntiFirefly = false; // Disabled in the pinned shader build.
        if (b->integration.SetDenoiserSettings(id, &settings) != nrd::Result::SUCCESS) return nullptr;
        return b.release();
    } catch (...) { return nullptr; }
}

// The caller retires all submissions before freeing or reusing a queued frame.
API716 void __cdecl ProseccoReblurFree716(void* instance) noexcept {
    delete static_cast<Bridge*>(instance);
}

API716 int __cdecl ProseccoReblurRun716(void* instance, ID3D12GraphicsCommandList* list,
    ID3D12Resource* specHit, ID3D12Resource* normal, ID3D12Resource* viewZ, ID3D12Resource* mv,
    ID3D12Resource* out, const float* view, const float* projection,
    float jitterX, float jitterY, unsigned reset) noexcept {
    using R = nrd::ResourceType;
    if (!instance || !list || !view || !projection) return 0;
    auto& b = *static_cast<Bridge*>(instance);
    const auto type = list->GetType();
    if (b.poisoned || !sameDevice(list, b.device) ||
        (type != D3D12_COMMAND_LIST_TYPE_DIRECT && type != D3D12_COMMAND_LIST_TYPE_COMPUTE)) return 0;
    if (!(std::abs(jitterX) <= 0.5f && std::abs(jitterY) <= 0.5f)) return 0;
    for (unsigned i = 0; i < 16; ++i)
        if (!std::isfinite(view[i]) || !std::isfinite(projection[i])) return 0;
    ID3D12Resource* textures[] = {specHit, normal, viewZ, mv, out};
    constexpr R slots[] = {R::IN_SPEC_RADIANCE_HITDIST, R::IN_NORMAL_ROUGHNESS, R::IN_VIEWZ, R::IN_MV, R::OUT_SPEC_RADIANCE_HITDIST};
    constexpr auto rgba = DXGI_FORMAT_R16G16B16A16_FLOAT;
    constexpr DXGI_FORMAT formats[] = {rgba, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R32_FLOAT, rgba, rgba};
    nrd::ResourceSnapshot snapshot;
    snapshot.restoreInitialState = true;
    // NRD skips restoration for AccessBits::NONE. Use explicit outer COMMON
    // transitions and ask the integration to return to these known states.
    D3D12_RESOURCE_BARRIER barriers[5]{};
    for (unsigned i = 0; i < 5; ++i) {
        auto* tex = textures[i];
        if (!tex || !sameDevice(tex, b.device)) return 0;
        for (unsigned j = 0; j < i; ++j) if (tex == textures[j]) return 0;
        auto d = tex->GetDesc();
        if (d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || d.Width != b.width || d.Height != b.height ||
            d.DepthOrArraySize != 1 || d.MipLevels != 1 || d.SampleDesc.Count != 1 || d.Format != formats[i] ||
            (d.Flags & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE) ||
            (i >= 3 && !(d.Flags & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS))) return 0;
        nrd::Resource resource{};
        resource.d3d12.resource = tex;
        resource.state.access = i == 4 ? nri::AccessBits::SHADER_RESOURCE_STORAGE : nri::AccessBits::SHADER_RESOURCE;
        resource.state.layout = i == 4 ? nri::Layout::SHADER_RESOURCE_STORAGE : nri::Layout::SHADER_RESOURCE;
        resource.state.stages = nri::StageBits::COMPUTE_SHADER;
        snapshot.SetResource(slots[i], resource);
        auto read = type == D3D12_COMMAND_LIST_TYPE_DIRECT ? D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE : D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        barriers[i].Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        barriers[i].Transition = {tex, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_STATE_COMMON,
            i == 4 ? D3D12_RESOURCE_STATE_UNORDERED_ACCESS : read};
    }
    nrd::CommonSettings s{};
    std::copy_n(view, 16, s.worldToViewMatrix);
    std::copy_n(projection, 16, s.viewToClipMatrix);
    s.cameraJitter[0] = jitterX;
    s.cameraJitter[1] = jitterY;
    s.frameIndex = b.index;
    s.isMotionVectorInWorldSpace = true;
    s.motionVectorScale[2] = 1.f;
    const bool restart = reset || !b.index;
    if (restart) s.accumulationMode = nrd::AccumulationMode::CLEAR_AND_RESTART;
    const auto& prev = restart ? s : b.last;
    std::copy_n(prev.worldToViewMatrix, 16, s.worldToViewMatrixPrev);
    std::copy_n(prev.viewToClipMatrix, 16, s.viewToClipMatrixPrev);
    std::copy_n(prev.cameraJitter, 2, s.cameraJitterPrev);
    for (auto* size : {s.resourceSize, s.resourceSizePrev, s.rectSize, s.rectSizePrev}) {
        size[0] = b.width;
        size[1] = b.height;
    }
    try {
        b.poisoned = true;
        b.integration.NewFrame();
        if (b.integration.SetCommonSettings(s) != nrd::Result::SUCCESS) return 0;
        nri::CommandBufferD3D12Desc command{};
        command.d3d12CommandList = list;
        list->ResourceBarrier(5, barriers);
        b.integration.DenoiseD3D12(&id, 1, command, snapshot);
        for (auto& barrier : barriers) std::swap(barrier.Transition.StateBefore, barrier.Transition.StateAfter);
        list->ResourceBarrier(5, barriers);
        b.last = s;
        ++b.index;
        b.poisoned = false;
        return 1;
    } catch (...) {
        // The SDK can fail during recording. The caller must retire the
        // instance and its private scratch textures on any failure.
        return 0;
    }
}
