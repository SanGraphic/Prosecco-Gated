@echo off
setlocal
if not exist "upstream\CMakeLists.txt" exit /b 2
for /f %%G in ('git -C upstream rev-parse HEAD') do set "REV=%%G"
if /i not "%REV%"=="8f12a22fc90e6a3c7f5da4c9c3103633c842963a" exit /b 3
cmake -S upstream -B build -GNinja -DCMAKE_BUILD_TYPE=Release -DNRD_NRI=ON -DNRD_EMBEDS_DXBC_SHADERS=OFF -DNRD_EMBEDS_SPIRV_SHADERS=OFF -DNRD_EMBEDS_DXIL_SHADERS=ON -DREBLUR_PERFORMANCE_MODE=ON -DNRI_STATIC_LIBRARY=ON -DNRI_ENABLE_VALIDATION_SUPPORT=OFF -DNRD_STATIC_LIBRARY=ON -DNRD_SUPPORTS_CHECKERBOARD=OFF -DNRD_SUPPORTS_HISTORY_CONFIDENCE=OFF -DNRD_SUPPORTS_DISOCCLUSION_THRESHOLD_MIX=OFF -DNRD_SUPPORTS_ANTIFIREFLY=OFF -DNRD_NORMAL_ENCODING=2 -DSHADERMAKE_DXC_PATH="C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\dxc.exe" >cfg.log 2>&1
if errorlevel 1 exit /b 1
cmake --build build --target NRD NRI --parallel 2 || exit /b 1
cl /nologo /c /MP2 /MD /O2 /EHsc /std:c++17 /DNOMINMAX /DNDEBUG /DWIN32_LEAN_AND_MEAN /D_CRT_SECURE_NO_WARNINGS /DNRI_AGILITY_SDK_VERSION_MAJOR=620 /DNRI_ENABLE_AGILITY_SDK_SUPPORT=1 /DNRI_ENABLE_D3D12_SUPPORT=1 /DNRI_ENABLE_DEBUG_NAMES_AND_ANNOTATIONS=1 /DNRI_STATIC_LIBRARY=1 /DNRI_STREAMER_THREAD_SAFE=1 /d1trimfile:"%CD%" /Ibuild\_deps\d3d12ma-src\include /Ibuild\_deps\d3d12ma-src\src /Ibuild\_deps\agilitysdk-src\build\native\include /Ibuild\_deps\nri-src /Ibuild\_deps\nri-src\Include /Ibuild\_deps\nri-src\Source\Shared build\_deps\nri-src\Source\Shared\Shared.cpp build\_deps\nri-src\Source\Creation\Creation.cpp build\_deps\nri-src\Source\D3D12\ImplD3D12.cpp || exit /b 1
cl /nologo /O2 /MD /EHsc /std:c++17 /DNDEBUG /DNOMINMAX /DWIN32_LEAN_AND_MEAN /DNRI_STATIC_LIBRARY=1 /DNRD_STATIC_LIBRARY=1 /d1trimfile:"%CD%" /Iupstream\Include /Iupstream\Integration /Ibuild\_deps\nri-src\Include /Ibuild\_deps\agilitysdk-src\build\native\include /LD "%~dp0bridge.cpp" /Fe:Prosecco-Reblur.dll /link /OPT:REF /OPT:ICF upstream\_Bin\NRD.lib Creation.obj Shared.obj ImplD3D12.obj build\_deps\shadermake-build\ShaderMakeBlob.lib d3d12.lib dxgi.lib dxguid.lib user32.lib advapi32.lib
if errorlevel 1 exit /b 1
certutil -hashfile Prosecco-Reblur.dll SHA256
