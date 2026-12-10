cmake_minimum_required(VERSION 3.25)
project(SwitchGamesRecomp C CXX)
if(WIN32)
    # Compiler arguments through response files: Bitdefender holds each compiler process for a second, one at a time,
    # when its command line has vcpkg's installed/<triplet>/include (the runtime's files: 40 s of a clean build).
    set(CMAKE_NINJA_FORCE_RESPONSE_FILE ON)
    enable_language(RC)  # assets/acnhrecomp.rc: the executables' icon
    # clang-cl + Ninja uses cmake_llvm_rc (preprocess via clang-cl, then rc.exe). That path breaks here
    # ("Empty resource compilation command", literal -I SOURCE_DIR). Compile .rc with rc.exe instead.
    function(nx_add_windows_rc target rc_relpath)
        if(NOT WIN32)
            return()
        endif()
        set(_rc "${CMAKE_SOURCE_DIR}/${rc_relpath}")
        if(CMAKE_CXX_COMPILER_ID MATCHES "Clang")
            set(_rc_dir "${CMAKE_CURRENT_BINARY_DIR}/CMakeFiles/${target}.dir/assets")
            set(_rc_res "${_rc_dir}/acnhrecomp.rc.res")
            file(MAKE_DIRECTORY "${_rc_dir}")
            add_custom_command(
                OUTPUT "${_rc_res}"
                COMMAND "${CMAKE_RC_COMPILER}" /nologo /fo "${_rc_res}" "${_rc}"
                WORKING_DIRECTORY "${CMAKE_SOURCE_DIR}/assets"
                DEPENDS "${_rc}" "${CMAKE_SOURCE_DIR}/assets/acnhrecomp.ico"
                COMMENT "Building RC object acnhrecomp.rc.res"
                VERBATIM)
            target_sources(${target} PRIVATE "${_rc_res}")
        else()
            target_sources(${target} PRIVATE "${_rc}")
        endif()
    endfunction()
endif()

set(CMAKE_CXX_STANDARD 20)
if(ANDROID)
    # Thin archives: the generated modules' libraries list their objects instead of copying them (main alone has
    # ~3 GB of objects for Android; a copy doubled the build's disk use).
    set(CMAKE_CXX_ARCHIVE_CREATE "<CMAKE_AR> qcT <TARGET> <LINK_FLAGS> <OBJECTS>")
    set(CMAKE_CXX_ARCHIVE_APPEND "<CMAKE_AR> qT <TARGET> <LINK_FLAGS> <OBJECTS>")
    # The NDK's toolchain adds -g: debug info made main's objects 3.9 GB and lib<game>.so 2.4 GB (224 MB stripped).
    # The runtime symbolizes guest code itself (nx::describe), so none is needed.
    add_compile_options(-g0)
endif()
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Build speed, same output: ccache when installed (a rebuild in a new build folder, or after an update that leaves
# most generated files unchanged, reuses the objects; the precompiled headers need its sloppiness settings), and
# lld on Linux when installed (the system's ld.bfd takes minutes and GBs of RAM on the game's objects).
find_program(NX_CCACHE ccache)
if(NX_CCACHE AND NOT CMAKE_CXX_COMPILER_LAUNCHER AND NOT MSVC)
    set(CMAKE_CXX_COMPILER_LAUNCHER "${CMAKE_COMMAND};-E;env;CCACHE_SLOPPINESS=pch_defines,time_macros,include_file_mtime,include_file_ctime;${NX_CCACHE}")
    set(CMAKE_C_COMPILER_LAUNCHER "${NX_CCACHE}")
endif()
if(UNIX AND NOT APPLE AND NOT ANDROID)
    find_program(NX_LLD NAMES ld.lld lld)
    if(NX_LLD)
        add_link_options(-fuse-ld=lld)
    endif()
endif()

# The game this build is for: games/<NX_GAME>/ holds what only that game needs (game.cpp: nx/game.h), the shared
# runtime is the rest. One build directory per game.
set(NX_GAME "acnh" CACHE STRING "Game to build (a folder under games/)")
set(NX_GAME_DIR "${CMAKE_SOURCE_DIR}/games/${NX_GAME}")
if(NOT EXISTS "${NX_GAME_DIR}/game.cpp")
    message(FATAL_ERROR "games/${NX_GAME}/game.cpp not found")
endif()

# Generated code of the game (python -m recomp <nso> <gen dir>/<module> --name <module> --base ...). Never committed.
set(NX_GEN_DEFAULT "${CMAKE_SOURCE_DIR}/private/${NX_GAME}/gen")
set(NX_GEN_DIR "${NX_GEN_DEFAULT}" CACHE PATH "Recompiled module sources")

if(CMAKE_CXX_COMPILER_ID MATCHES "Clang")
    add_compile_options(-Wno-unused-label -Wno-unused-value -Wno-parentheses-equality -Wno-unused-variable
                        -Wno-unused-but-set-variable -Wno-constant-logical-operand -Wno-unused-function)
endif()
# The x86-64 level the player and the game's code are built for (Linux, Windows): v3 (AVX2, FMA, BMI1/2, F16C, LZCNT,
# MOVBE: Intel Haswell, AMD Zen and newer), or v2 (SSE4.2, POPCNT: the CPUs before them, ACNHRecomp #46). A release
# carries both players: acnh (v3) and acnh_compat (a second build at v2, tools/package_release_*.sh); the launcher
# starts the one this CPU runs. The launcher and the preparation are built without either, so they
# run on any x86-64 and say what is missing.
set(NX_X86_LEVEL "v3" CACHE STRING "x86-64 level of the player and the game's code: v3 or v2")
set_property(CACHE NX_X86_LEVEL PROPERTY STRINGS v3 v2)
if(NOT NX_X86_LEVEL MATCHES "^v[23]$")
    message(FATAL_ERROR "NX_X86_LEVEL: v3 or v2, not ${NX_X86_LEVEL}")
endif()
string(SUBSTRING "${NX_X86_LEVEL}" 1 1 NX_X86_LEVEL_NUMBER)
set(NX_X86_MARCH "x86-64-${NX_X86_LEVEL}")  # -march (Linux; clang-cl's /clang:-march)
if(MSVC)
    # /EHs, not /EHsc: the player catches C++ exceptions (nx::LongJmp), and clang-cl has them off. The "c" would let the
    # compiler assume an extern "C" function never throws, so it may drop the catch around a call such as
    # acnh_loader_call, which throws the guest's longjmp (issue #682; tests/eh_extern_c_test.cpp).
    # CMake's own default flags hold /EHsc (and clang-cl spells it -EHsc) for MSVC and clang-cl, and a later /EHs does
    # not cancel it: it is replaced here, in the base flags and every configuration's (every target below, the player
    # and the tests, takes the flags from this directory).
    string(REGEX REPLACE "[-/]EHsc" "/EHs" CMAKE_CXX_FLAGS "${CMAKE_CXX_FLAGS}")
    foreach(config DEBUG RELEASE RELWITHDEBINFO MINSIZEREL)
        string(REGEX REPLACE "[-/]EHsc" "/EHs" CMAKE_CXX_FLAGS_${config} "${CMAKE_CXX_FLAGS_${config}}")
    endforeach()
    add_compile_options(/EHs)
    if(MSVC OR CMAKE_CXX_COMPILER_FRONTEND_VARIANT STREQUAL "MSVC")
        foreach(flags
                CMAKE_CXX_FLAGS
                CMAKE_CXX_FLAGS_DEBUG
                CMAKE_CXX_FLAGS_RELEASE
                CMAKE_CXX_FLAGS_RELWITHDEBINFO
                CMAKE_CXX_FLAGS_MINSIZEREL)
            if("${${flags}}" MATCHES "EHsc")
                message(FATAL_ERROR "${flags} still contains EHsc (${${flags}}); it must be /EHs so the player can catch C++ exceptions (issue #682)")
            endif()
        endforeach()
    endif()
    if(NX_X86_LEVEL STREQUAL "v3")
        add_compile_options(/arch:AVX2)
    endif()
endif()
# The player's check of the CPU before its own code runs (runtime/src/cpu_guard.cpp), built without the level's flags
function(nx_add_cpu_guard target)
    add_library(${target}_cpu_guard OBJECT runtime/src/cpu_guard.cpp)
    target_include_directories(${target}_cpu_guard PRIVATE runtime/src)
    target_compile_definitions(${target}_cpu_guard PRIVATE NX_X86_LEVEL_BUILT=${NX_X86_LEVEL_NUMBER})
    get_target_property(opts ${target}_cpu_guard COMPILE_OPTIONS)
    if(opts)
        list(REMOVE_ITEM opts /arch:AVX2)
        set_target_properties(${target}_cpu_guard PROPERTIES COMPILE_OPTIONS "${opts}")
    endif()
    target_sources(${target} PRIVATE $<TARGET_OBJECTS:${target}_cpu_guard>)
endfunction()
# Generated code built here at x86-64-v2 rather than by gamelib.cpp: its std::fma is prepare/gamelib/soft_fma.c's exact
# one, as in the game folder's libraries, whatever C runtime it is linked with. soft_fma.h, included first in the
# code (nx_use_soft_fma), has it call nx_fma and nx_fmaf, which what it is linked into carries (nx_add_soft_fma): it
# does not link without them.
function(nx_use_soft_fma target)
    if(NX_X86_LEVEL STREQUAL "v2" AND NOT ANDROID AND NOT APPLE)
        set(header "${CMAKE_SOURCE_DIR}/prepare/gamelib/soft_fma.h")
        if(MSVC)
            target_compile_options(${target} PRIVATE "/FI${header}")
        else()
            target_compile_options(${target} PRIVATE "SHELL:-include \"${header}\"")
        endif()
    endif()
endfunction()
function(nx_add_soft_fma target)
    if(NX_X86_LEVEL STREQUAL "v2")
        add_library(${target}_soft_fma OBJECT prepare/gamelib/soft_fma.c)
        if(MSVC)
            target_compile_options(${target}_soft_fma PRIVATE /clang:-march=${NX_X86_MARCH} /clang:-ffp-contract=off)
        else()
            target_compile_options(${target}_soft_fma PRIVATE -march=${NX_X86_MARCH} -ffp-contract=off -fPIC)
        endif()
        target_sources(${target} PRIVATE $<TARGET_OBJECTS:${target}_soft_fma>)
    endif()
endfunction()
if(WIN32)
    add_compile_definitions(NOMINMAX WIN32_LEAN_AND_MEAN)
endif()

include(FetchContent)
# zstd (BSD): the NookKit message patches unpack and repack the game's Message/*.sarc.zs in memory
# (runtime/src/nookkit.cpp). Fetched as a release archive on the first configure, static, library only. Here, above
# the unit tests and the tests-only return() below, so nookkit_synthetic_test (#772) has it too.
set(ZSTD_BUILD_PROGRAMS OFF CACHE BOOL "" FORCE)
set(ZSTD_BUILD_SHARED OFF CACHE BOOL "" FORCE)
set(ZSTD_BUILD_STATIC ON CACHE BOOL "" FORCE)
set(ZSTD_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(ZSTD_BUILD_DICTBUILDER OFF CACHE BOOL "" FORCE)
set(ZSTD_LEGACY_SUPPORT OFF CACHE BOOL "" FORCE)
set(ZSTD_MULTITHREAD_SUPPORT OFF CACHE BOOL "" FORCE)
FetchContent_Declare(zstd
    URL https://github.com/facebook/zstd/releases/download/v1.5.7/zstd-1.5.7.tar.gz
    URL_HASH SHA256=eb33e51f49a15e023950cd7825ca74a4a2b43db8354825ac24fc1b7ee09e6fa3
    SOURCE_SUBDIR build/cmake
    EXCLUDE_FROM_ALL)
FetchContent_MakeAvailable(zstd)

# Unit tests of runtime pieces that build without the game (docs/nvn/WINDOWS-PLAN.md, "Test plan"): ctest.
option(NX_TESTS "Build the standalone unit tests" OFF)
if(NX_TESTS AND NOT ANDROID)
    enable_testing()
    # A C++ exception ends in nx::fatal at the edge to Rust, not in an unwind through a Rust frame (issue #682).
    add_executable(host_guard_test tests/host_guard_test.cpp)
    target_include_directories(host_guard_test PRIVATE runtime/include runtime/src)
    add_test(NAME host_guard COMMAND host_guard_test)
    add_executable(gpu_pick_test tests/gpu_pick_test.cpp runtime/src/nvn/nvn_gpu_pick.cpp)
    target_compile_definitions(gpu_pick_test PRIVATE NX_GPU_PICK_STANDALONE)
    target_include_directories(gpu_pick_test PRIVATE runtime/src/nvn)
    add_test(NAME gpu_pick COMMAND gpu_pick_test)
    add_executable(aspect_test tests/aspect_test.cpp runtime/src/nvn/nvn_aspect.cpp)
    target_include_directories(aspect_test PRIVATE runtime/src/nvn)
    add_test(NAME aspect COMMAND aspect_test)
    add_executable(device_class_test tests/device_class_test.cpp)
    target_include_directories(device_class_test PRIVATE runtime/src)
    add_test(NAME device_class COMMAND device_class_test)
    add_executable(frame_rate_policy_test tests/frame_rate_policy_test.cpp)
    target_include_directories(frame_rate_policy_test PRIVATE runtime/src)
    add_test(NAME frame_rate_policy COMMAND frame_rate_policy_test)
    add_executable(pacing_test tests/pacing_test.cpp)
    target_include_directories(pacing_test PRIVATE runtime/src runtime/src/nvn)
    add_test(NAME pacing COMMAND pacing_test)
    # The Android AAudio output against a fake AAudio (#751); needs pthreads only.
    find_package(Threads REQUIRED)
    add_executable(android_audio_test tests/android_audio_test.cpp)
    target_include_directories(android_audio_test PRIVATE tests/fake_aaudio runtime/include)
    target_link_libraries(android_audio_test PRIVATE Threads::Threads)
    add_test(NAME android_audio COMMAND android_audio_test)
    add_executable(pad_keys_test tests/pad_keys_test.cpp)
    target_include_directories(pad_keys_test PRIVATE runtime/src runtime/include)
    add_test(NAME pad_keys COMMAND pad_keys_test)
    if(WIN32)
        # A LongJmp thrown through an extern "C" function reaches the caller's catch (needs /EHs, set above).
        add_executable(eh_extern_c_test tests/eh_extern_c_test.cpp tests/eh_extern_c_thrower.cpp)
        target_include_directories(eh_extern_c_test PRIVATE runtime/include)
        add_test(NAME eh_extern_c COMMAND eh_extern_c_test)
    endif()
    add_executable(budget_test tests/budget_test.cpp)
    target_include_directories(budget_test PRIVATE games/acnh)
    add_test(NAME budget COMMAND budget_test)
    add_executable(test_virtual_pad_test tests/test_virtual_pad_test.cpp runtime/src/test_virtual_pad.cpp)
    target_compile_definitions(test_virtual_pad_test PRIVATE NX_TEST_VIRTUAL_PAD_STANDALONE
                                                      NX_PAD_FIXTURE="${CMAKE_CURRENT_SOURCE_DIR}/tests/mac/hotplug.pad")
    target_include_directories(test_virtual_pad_test PRIVATE runtime/src)
    add_test(NAME test_virtual_pad COMMAND test_virtual_pad_test)
    add_executable(driver_trial_test tests/driver_trial_test.cpp)
    target_include_directories(driver_trial_test PRIVATE runtime/src)
    add_test(NAME driver_trial COMMAND driver_trial_test)
    add_executable(jpeg_size_test tests/jpeg_size_test.cpp)
    target_include_directories(jpeg_size_test PRIVATE runtime/src)
    add_test(NAME jpeg_size COMMAND jpeg_size_test)
    add_executable(save_profiles_test tests/save_profiles_test.cpp)
    target_link_libraries(save_profiles_test PRIVATE nx_save_storage)
    add_test(NAME save_profiles COMMAND save_profiles_test)
    # The one rule for boolean NX_* switches (#752): 0, false, off, no or empty is off, anything else on.
    add_executable(env_flag_test tests/env_flag_test.cpp)
    target_include_directories(env_flag_test PRIVATE runtime/include)
    add_test(NAME env_flag COMMAND env_flag_test)
    add_executable(guest_path_test tests/guest_path_test.cpp)
    target_include_directories(guest_path_test PRIVATE runtime/src)
    add_test(NAME guest_path COMMAND guest_path_test)
    # Not run: upstream's recomplauncher_test reads the launcher's file code, which we ported to Rust and deleted (#496, 34c20dd).
    # Not built: upstream's nookkit_test needs the game's RomFS. nookkit_synthetic_test runs NookKit's patches on
    # tiny MSBT, BCSV, BYML and SARC files it makes itself (#772).
    add_executable(nookkit_synthetic_test tests/nookkit_synthetic_test.cpp runtime/src/nookkit.cpp)
    target_include_directories(nookkit_synthetic_test PRIVATE runtime/src runtime/include)
    target_link_libraries(nookkit_synthetic_test PRIVATE libzstd_static)
    add_test(NAME nookkit_synthetic COMMAND nookkit_synthetic_test)
    add_executable(tiling_test tests/tiling_test.cpp runtime/src/nvn/nvn_tiling.cpp)
    target_include_directories(tiling_test PRIVATE runtime/src/nvn)
    add_test(NAME tiling COMMAND tiling_test --selftest)
    add_executable(polygon_offset_test tests/polygon_offset_test.cpp)
    target_include_directories(polygon_offset_test PRIVATE runtime/src/nvn)
    add_test(NAME polygon_offset COMMAND polygon_offset_test)
    add_executable(amiibo_decode_test tests/amiibo_decode_test.cpp runtime/src/amiibo_decode.cpp)
    target_include_directories(amiibo_decode_test PRIVATE runtime/src)
    add_test(NAME amiibo_decode COMMAND amiibo_decode_test)
    if(UNIX)  # Android's import; POSIX calls
        add_executable(amiibo_import_test tests/amiibo_import_test.cpp runtime/src/amiibo_import.cpp
                       runtime/src/amiibo_decode.cpp)
        target_include_directories(amiibo_import_test PRIVATE runtime/src)
        add_test(NAME amiibo_import COMMAND amiibo_import_test)
    endif()
    # Android's driver import (Java without Android's classes), where there is a JDK.
    find_program(NX_JAVAC javac)
    find_program(NX_JAVA java)
    if(NX_JAVAC AND NX_JAVA)  # the home screen's choice while the game runs (#758, #838)
        set(_home_classes "${CMAKE_BINARY_DIR}/home_arrival_classes")
        file(MAKE_DIRECTORY "${_home_classes}")
        add_test(NAME home_arrival_build COMMAND "${NX_JAVAC}" -encoding UTF-8 -nowarn -d "${_home_classes}"
                 "${CMAKE_SOURCE_DIR}/android/java/io/github/acnhrecomp/HomeArrival.java"
                 "${CMAKE_SOURCE_DIR}/tests/HomeArrivalTest.java")
        add_test(NAME home_arrival COMMAND "${NX_JAVA}" -cp "${_home_classes}" io.github.acnhrecomp.HomeArrivalTest)
        set_tests_properties(home_arrival_build PROPERTIES FIXTURES_SETUP home_arrival_classes)
        set_tests_properties(home_arrival PROPERTIES FIXTURES_REQUIRED home_arrival_classes)
    endif()
    if(NX_JAVAC AND NX_JAVA AND NOT WIN32)  # Android's rename replaces a file; Java's on Windows refuses to (renameTo)
        set(_driver_classes "${CMAKE_BINARY_DIR}/driver_file_classes")
        file(MAKE_DIRECTORY "${_driver_classes}")
        add_test(NAME driver_file_build COMMAND "${NX_JAVAC}" -encoding UTF-8 -nowarn -d "${_driver_classes}"
                 "${CMAKE_SOURCE_DIR}/android/java/io/github/acnhrecomp/DriverFile.java"
                 "${CMAKE_SOURCE_DIR}/tests/DriverFileTest.java")
        add_test(NAME driver_file COMMAND "${NX_JAVA}" -cp "${_driver_classes}"
                 io.github.acnhrecomp.DriverFileTest "${CMAKE_BINARY_DIR}")
        set_tests_properties(driver_file_build PROPERTIES FIXTURES_SETUP driver_file_classes)
        set_tests_properties(driver_file PROPERTIES FIXTURES_REQUIRED driver_file_classes)
    endif()
    add_executable(astc_test tests/astc_test.cpp runtime/src/nvn/nvn_astc.cpp)
    target_include_directories(astc_test PRIVATE runtime/src/nvn)
    add_test(NAME astc COMMAND astc_test --selftest)
    add_executable(glyph_layout_test tests/glyph_layout_test.cpp)
    target_include_directories(glyph_layout_test PRIVATE runtime/src)
    add_test(NAME glyph_layout COMMAND glyph_layout_test)
    add_executable(game_root_test tests/game_root_test.cpp)
    target_include_directories(game_root_test PRIVATE runtime/src)
    add_test(NAME game_root COMMAND game_root_test)
    add_executable(controller_kind_test tests/controller_kind_test.cpp)
    target_include_directories(controller_kind_test PRIVATE runtime/src)
    add_test(NAME controller_kind COMMAND controller_kind_test ${CMAKE_CURRENT_SOURCE_DIR}/tests/data/pad_kinds.tsv)
    add_executable(pipeline_cache_blob_test tests/pipeline_cache_blob_test.cpp)
    target_include_directories(pipeline_cache_blob_test PRIVATE runtime/src/nvn)
    add_test(NAME pipeline_cache_blob COMMAND pipeline_cache_blob_test)
    add_executable(shader_cache_test tests/shader_cache_test.cpp runtime/src/nvn/nvn_shaders.cpp
                   runtime/src/nvn/nvn_spirv_reflect.cpp)
    target_compile_definitions(shader_cache_test PRIVATE NX_SHADERS_STANDALONE)
    target_include_directories(shader_cache_test PRIVATE runtime/src/nvn runtime/include)
    if(EXISTS "${CMAKE_SOURCE_DIR}/private/wonder/spirv")  # the game's own shaders: never in the repository
        add_test(NAME shader_cache COMMAND shader_cache_test "${CMAKE_SOURCE_DIR}/private/wonder")
    endif()
    if(APPLE AND NOT IOS AND NX_RUNTIME_ARCHIVE)
        add_executable(layout_test tests/layout_test.cpp runtime/src/memory_wrapper.cpp runtime/src/compact_layout.cpp)
        target_include_directories(layout_test PRIVATE runtime/include runtime/src "${NX_RUNTIME_INCLUDE}")
        target_compile_definitions(layout_test PRIVATE NX_COMPACT_LAYOUT=1)
        target_compile_options(layout_test PRIVATE -UNDEBUG)
        target_link_libraries(layout_test PRIVATE "${NX_RUNTIME_ARCHIVE}")
        add_test(NAME compact_layout COMMAND layout_test)
        # A C++ LongJmp (the static build's guest longjmp) crosses a Rust C-unwind frame (issue #682).
        add_executable(loader_unwind_test tests/loader_unwind_test.cpp)
        target_include_directories(loader_unwind_test PRIVATE runtime/include "${NX_RUNTIME_INCLUDE}")
        target_link_libraries(loader_unwind_test PRIVATE "${NX_RUNTIME_ARCHIVE}")
        add_test(NAME loader_unwind COMMAND loader_unwind_test)
        add_executable(desktop_layout_test tests/desktop_layout_test.cpp)
        target_include_directories(desktop_layout_test PRIVATE runtime/include)
        add_test(NAME desktop_layout COMMAND desktop_layout_test)
    elseif(APPLE AND NOT IOS)
        add_executable(desktop_layout_test tests/desktop_layout_test.cpp)
        target_include_directories(desktop_layout_test PRIVATE runtime/include)
        add_test(NAME desktop_layout COMMAND desktop_layout_test)
    endif()
    add_executable(touch_safe_test tests/touch_safe_test.cpp)
    target_include_directories(touch_safe_test PRIVATE runtime/src)
    target_compile_options(touch_safe_test PRIVATE -UNDEBUG)
    add_test(NAME touch_safe COMMAND touch_safe_test)
    if(APPLE AND NOT IOS AND NX_RUNTIME_ARCHIVE)  # the layout is Rust now: the test links the archive
        add_executable(touch_input_test tests/touch_input_test.cpp runtime/src/touch_input.cpp)
        target_include_directories(touch_input_test PRIVATE runtime/include runtime/src)
        target_compile_options(touch_input_test PRIVATE -UNDEBUG)
        target_link_libraries(touch_input_test PRIVATE "${NX_RUNTIME_ARCHIVE}")
        add_test(NAME touch_input COMMAND touch_input_test)
        # ACNH's drawn touch controls and the right stick (crates/runtime/src/input/, through touch_layout_wrapper.cpp)
        add_executable(touch_layout_test tests/touch_layout_test.cpp runtime/src/touch_layout_wrapper.cpp)
        target_include_directories(touch_layout_test PRIVATE runtime/include runtime/src "${NX_RUNTIME_INCLUDE}")
        target_link_libraries(touch_layout_test PRIVATE "${NX_RUNTIME_ARCHIVE}")
        add_test(NAME touch_layout COMMAND touch_layout_test)
    endif()
    add_executable(ldn_net_test tests/ldn_net_test.cpp)
    target_include_directories(ldn_net_test PRIVATE runtime/src)
    if(WIN32)
        target_link_libraries(ldn_net_test PRIVATE ws2_32)
    endif()
    add_test(NAME ldn_net COMMAND ldn_net_test)
    add_executable(finger_queue_test tests/finger_queue_test.cpp)
    target_include_directories(finger_queue_test PRIVATE runtime/src)
    add_test(NAME finger_queue COMMAND finger_queue_test)
    if(CMAKE_SYSTEM_PROCESSOR MATCHES "^(x86_64|amd64|AMD64)$" AND NOT MSVC)  # the fma of x86-64-v2 game libraries
        add_executable(soft_fma_test tests/soft_fma_test.cpp prepare/gamelib/soft_fma.c)
        target_include_directories(soft_fma_test PRIVATE runtime/src prepare/gamelib)
        target_compile_options(soft_fma_test PRIVATE -ffp-contract=off)
        add_test(NAME soft_fma COMMAND soft_fma_test)
    endif()
    if(WIN32)
        if(NX_RUNTIME_ARCHIVE)
            add_executable(memguard_test tests/memguard_test.cpp runtime/src/memory_wrapper.cpp)
            target_include_directories(memguard_test PRIVATE runtime/include runtime/src "${NX_RUNTIME_INCLUDE}")
            # What Rust std links on windows-msvc, plus what the runtime's platform/windows.rs calls: dxgi (CreateDXGIFactory1,
            # wait_vblank) and winmm (timeBeginPeriod, tune_process).
            target_link_libraries(memguard_test PRIVATE "${NX_RUNTIME_ARCHIVE}" psapi userenv ntdll ws2_32 bcrypt synchronization advapi32 dbghelp
                                  dxgi winmm)
        else()
            add_executable(memguard_test tests/memguard_test.cpp)
            target_link_libraries(memguard_test PRIVATE psapi)
        endif()
        add_test(NAME memguard COMMAND memguard_test)
    endif()
endif()

# Native Metal backend (docs/NATIVE_METAL.md), macOS only: SPIRV-Cross (Apache-2.0) turns the shaders into MSL.
# Fetched at a fixed revision on the first configure. metal_shader_check runs every shader of a game through it
# (cmake --build <dir> --target metal_shader_check; metal_shader_check private/acnh). Skipped for iOS, which sets
# APPLE too: nothing in the player links nx_mtl (8.03b).
if(APPLE AND NOT IOS)
    include(FetchContent)
    set(SPIRV_CROSS_CLI OFF CACHE BOOL "" FORCE)
    set(SPIRV_CROSS_ENABLE_TESTS OFF CACHE BOOL "" FORCE)
    set(SPIRV_CROSS_ENABLE_C_API OFF CACHE BOOL "" FORCE)
    set(SPIRV_CROSS_ENABLE_HLSL OFF CACHE BOOL "" FORCE)
    set(SPIRV_CROSS_ENABLE_CPP OFF CACHE BOOL "" FORCE)
    set(SPIRV_CROSS_ENABLE_REFLECT OFF CACHE BOOL "" FORCE)
    set(SPIRV_CROSS_ENABLE_UTIL OFF CACHE BOOL "" FORCE)
    FetchContent_Declare(spirv_cross GIT_REPOSITORY https://github.com/KhronosGroup/SPIRV-Cross.git
                         GIT_TAG vulkan-sdk-1.4.309.0 GIT_SHALLOW TRUE EXCLUDE_FROM_ALL)
    FetchContent_MakeAvailable(spirv_cross)
    add_library(nx_mtl STATIC runtime/src/mtl/mtl_shaders.cpp)
    target_include_directories(nx_mtl PUBLIC runtime/src)
    target_link_libraries(nx_mtl PUBLIC spirv-cross-msl)
    enable_language(OBJCXX)
    if(EXISTS "${CMAKE_SOURCE_DIR}/tests/metal_shader_check.mm")  # not in the release packages
        add_executable(metal_shader_check EXCLUDE_FROM_ALL tests/metal_shader_check.mm)
        target_link_libraries(metal_shader_check PRIVATE nx_mtl "-framework Metal" "-framework Foundation")
        set_target_properties(metal_shader_check PROPERTIES OBJCXX_STANDARD 20)
    endif()
endif()

# Dear ImGui: the settings screen and the launcher. Prepare downloads it into private/third_party/imgui.
set(NX_IMGUI_DIR "${CMAKE_SOURCE_DIR}/private/third_party/imgui" CACHE PATH "Dear ImGui sources")

add_library(nx_save_storage STATIC runtime/src/save_storage.cpp runtime/src/save_profiles.cpp
    runtime/src/save_lock.cpp)
target_include_directories(nx_save_storage PUBLIC ${CMAKE_SOURCE_DIR}/runtime/src)

# What the player and lib<game>_game must agree on (the CPU context, the module tables, the runtime's calls): a game
# library built from other headers is refused at start, asking for the game folder to be prepared again. Computed
# before the game's targets and the preparation (prepare/prepare.cmake), which compiles the game folder's libraries
# with it.
set(NX_ABI_TEXT "")
foreach(h cpu.h module.h runtime.h)
    file(READ "${CMAKE_SOURCE_DIR}/runtime/include/nx/${h}" t)
    string(APPEND NX_ABI_TEXT "${t}")
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${CMAKE_SOURCE_DIR}/runtime/include/nx/${h}")
endforeach()
string(SHA1 NX_GAME_ABI "${NX_ABI_TEXT}")
string(SUBSTRING "${NX_GAME_ABI}" 0 12 NX_GAME_ABI)

if(NOT ANDROID AND NOT IOS)
    include(prepare/io/io.cmake)  # preparing the game folder: the player's ExeFS and RomFS, the packs
endif()

# The game folder's preparation (prepare/README.md): the recompiler (nx_recomp, acnh_recomp), the game library's build
# and the stages (nx_gamelib, nx_prepare) and the command line acnh_prepare, on desktop only: the APK carries no
# on-phone preparation (#721). Not in a desktop build with the generated code (NX_GEN_PROBE, used below too: made by
# the Rust recompiler (crates/recomp)).
file(GLOB NX_GEN_PROBE "${NX_GEN_DIR}/main/*.cpp")
if(NOT ANDROID AND NOT NX_GEN_PROBE)
    include(prepare/recomp/recomp.cmake)
    include(prepare/prepare.cmake)  # the game library's build (gamelib), the stages, acnh_prepare
endif()

# Desktop: the game's code from the game folder (game/<platform>/lib<game>_game, which the preparation builds)
# instead of linked into the executable: the player then only needs the folder.
option(NX_GAME_FROM_FOLDER "Desktop: load the game's code from the game folder" OFF)

# Without the generated code (a checkout with no game data) only the tests and recompiler above are built.
# Android builds the runtime without it too: the app (lib<game>.so) holds no game code and loads lib<game>_game.so,
# made from the player's own copy on their computer, from the game folder picked on the phone (docs/ANDROID.md). So
# does the desktop player (NX_GAME_FROM_FOLDER): the release's, which loads the game folder's library.
if(NOT NX_GEN_PROBE AND NOT ANDROID AND NOT NX_GAME_FROM_FOLDER)
    message(WARNING "No generated code in ${NX_GEN_DIR}/main: building the unit tests only")
    return()
endif()

# Extra modules some games recompile too (ACNH: subsdk0 = nn::movie). Present when their generated code is.
set(NX_MODULES)
if(NX_GEN_PROBE)
    set(NX_MODULES main sdk)
endif()
if(EXISTS "${NX_GEN_DIR}/subsdk0/table.cpp")
    list(APPEND NX_MODULES subsdk0)
endif()
set(NX_GAME_LIBS)
foreach(mod ${NX_MODULES})
    list(APPEND NX_GAME_LIBS game_${mod})
    file(GLOB src CONFIGURE_DEPENDS "${NX_GEN_DIR}/${mod}/*.cpp")
    add_library(game_${mod} STATIC ${src})
    target_include_directories(game_${mod} PRIVATE runtime/include "${NX_GEN_DIR}/${mod}")
    nx_use_soft_fma(game_${mod})
    # Every generated file starts with #include "funcs.h" (the module's load address + nx/cpu.h): parsed once into a
    # precompiled header instead of once per file (~1000 files). The code it compiles is the same.
    if(EXISTS "${NX_GEN_DIR}/${mod}/funcs.h")
        target_precompile_headers(game_${mod} PRIVATE "${NX_GEN_DIR}/${mod}/funcs.h")
        # table.cpp is built with other visibility options on Android (below): a header of its own
        set_source_files_properties("${NX_GEN_DIR}/${mod}/table.cpp" TARGET_DIRECTORY game_${mod}
                                    PROPERTIES SKIP_PRECOMPILE_HEADERS ON)
    endif()
    if(ANDROID)
        # Hidden visibility: calls between recompiled functions are direct, not through the PLT.
        # armv8.2-a+crypto: cpu.h's AES/SHA paths need __ARM_FEATURE_AES/SHA2 (the NDK default armv8-a has neither).
        target_compile_options(game_${mod} PRIVATE -O2 -fPIC -fvisibility=hidden -fno-semantic-interposition
                               -march=armv8.2-a+crypto)
        # The module's table (nx_module_<name>) is what the app looks up in lib<game>_game.so.
        set_source_files_properties("${NX_GEN_DIR}/${mod}/table.cpp" TARGET_DIRECTORY game_${mod}
                                    PROPERTIES COMPILE_OPTIONS -fvisibility=default)
    elseif(APPLE)
        target_compile_options(game_${mod} PRIVATE -O2 -fvisibility=hidden)
        if(NX_GAME_FROM_FOLDER)  # the module's table is what the player looks up in lib<game>_game.dylib
            set_source_files_properties("${NX_GEN_DIR}/${mod}/table.cpp" TARGET_DIRECTORY game_${mod}
                                        PROPERTIES COMPILE_OPTIONS -fvisibility=default)
        endif()
    elseif(UNIX)
        # Linux x86-64: AVX2/FMA/BMI as the Windows build (/arch:AVX2), or x86-64-v2 (NX_X86_LEVEL); no FMA
        # contraction, so a guest fmul + fadd rounds twice, as on the Switch.
        target_compile_options(game_${mod} PRIVATE -O2 -fvisibility=hidden -march=${NX_X86_MARCH} -ffp-contract=off)
        if(NX_GAME_FROM_FOLDER)  # the module's table is what the player looks up in lib<game>_game.so
            set_source_files_properties("${NX_GEN_DIR}/${mod}/table.cpp" TARGET_DIRECTORY game_${mod}
                                        PROPERTIES COMPILE_OPTIONS -fvisibility=default)
        endif()
    elseif(CMAKE_CXX_COMPILER_ID MATCHES "Clang")
        # Windows, clang-cl: /arch:AVX2 comes from above (x86-64-v2: -march here); no FMA contraction either (clang
        # fuses within a statement by default). -O1: 12% less compile time than -O2 for code of the same size.
        target_compile_options(game_${mod} PRIVATE /clang:-O1 /clang:-ffp-contract=off)
        if(NX_X86_LEVEL STREQUAL "v2")
            target_compile_options(game_${mod} PRIVATE /clang:-march=${NX_X86_MARCH})
        endif()
    endif()
endforeach()

set(NX_RUNTIME_SOURCES
    runtime/src/compact_layout.cpp
    runtime/src/files_wrapper.cpp
    runtime/src/host/game_loader_dynamic.cpp
    runtime/src/sampler.cpp
    runtime/src/loader_wrapper.cpp
    runtime/src/bug_report.cpp
    runtime/src/memory_wrapper.cpp
    runtime/src/kernel_wrapper.cpp
    runtime/src/host/ipc_service_host.cpp
    runtime/src/services_wrapper.cpp
    runtime/src/host/services_host.cpp
    runtime/src/host/services_movie_host.cpp
    runtime/src/input_wrapper.cpp
    runtime/src/touch_layout_wrapper.cpp
    runtime/src/hle_vsock.cpp
    runtime/src/ldn_link.cpp
    runtime/src/ldn_lan.cpp
    runtime/src/audio_wrapper.cpp
    runtime/src/nfp_host.cpp
    runtime/src/acnh_amiibo_hook.cpp
    runtime/src/amiibo_decode.cpp
    runtime/src/config_wrapper.cpp
    runtime/src/time_wrapper.cpp
    runtime/src/discord_presence.cpp
    runtime/src/glyphs.cpp
    runtime/src/touch_input.cpp
    runtime/src/platform_wrapper.cpp
    runtime/src/host/platform_android_thermal.cpp
    runtime/src/frame_stats.cpp
    runtime/src/nvn/nvn_caps.cpp
    runtime/src/nvn/nvn_renderpass.cpp
    runtime/src/nvn/nvn_gpu_busy.cpp
    runtime/src/nvn/nvn_checkpoints.cpp
    runtime/src/nvn/nvn_janitor.cpp
    runtime/src/nvn/nvn_trace.cpp
    runtime/src/nvn/nvn_device.cpp
    runtime/src/nvn/nvn_objects.cpp
    runtime/src/nvn/nvn_incarnation.cpp
    runtime/src/nvn/nvn_texture_layout.cpp
    runtime/src/nvn/nvn_program.cpp
    runtime/src/nvn/nvn_queue.cpp
    runtime/src/nvn/nvn_cmd.cpp
    runtime/src/nvn/nvn_state.cpp
    runtime/src/nvn/nvn_format.cpp
    runtime/src/nvn/nvn_enums.cpp
    runtime/src/nvn/nvn_sampler.cpp
    runtime/src/nvn/nvn_sampler_objects.cpp
    runtime/src/nvn/nvn_draw_state.cpp
    runtime/src/nvn/nvn_raster.cpp
    runtime/src/nvn/nvn_worker.cpp
    runtime/src/nvn/nvn_shaders.cpp
    runtime/src/nvn/nvn_spirv_reflect.cpp
    runtime/src/nvn/nvn_tiling.cpp
    runtime/src/nvn/nvn_vk.cpp
    runtime/src/nvn/nvn_gpu_pick.cpp
    runtime/src/nvn/nvn_image.cpp
    runtime/src/nvn/nvn_frames.cpp
    runtime/src/nvn/nvn_dedup.cpp
    runtime/src/nvn/nvn_written.cpp
    runtime/src/nvn/nvn_zero_copy.cpp
    runtime/src/nvn/nvn_replay.cpp
    runtime/src/nvn/nvn_debug.cpp
    runtime/src/nvn/nvn_binds.cpp
    runtime/src/nvn/nvn_copy.cpp
    runtime/src/nvn/nvn_pipeline.cpp
    runtime/src/nvn/nvn_dummy.cpp
    runtime/src/nvn/nvn_pipeline_cache.cpp
    runtime/src/nvn/nvn_upload.cpp
    runtime/src/nvn/nvn_astc.cpp
    runtime/src/nvn/nvn_spirv_patch.cpp
    runtime/src/nvn/nvn_spirv_clip.cpp
    runtime/src/nvn/nvn_spirv_nan.cpp
    runtime/src/nvn/nvn_spirv_fragcoord.cpp
    runtime/src/nvn/nvn_spirv_instance.cpp
    runtime/src/nvn/nvn_spirv_alpha.cpp
    runtime/src/nvn/nvn_spirv_clamp.cpp
    runtime/src/nvn/nvn_spirv_motion.cpp
    runtime/src/nvn/nvn_screenshot.cpp
    runtime/src/nvn/nvn_vk_defer.cpp
    runtime/src/nvn/nvn_aspect.cpp
    runtime/src/nvn/nvn_ultrawide.cpp
    runtime/src/nvn/nvn_present.cpp
    runtime/src/nvn/nvn_framegen.cpp
    runtime/src/nvn/nvn_temporal.cpp
    runtime/src/nvn/nvn_temporal_dlss.cpp
    runtime/src/nvn/nvn_bc.cpp
    runtime/src/nvn/nvn_draw.cpp
    runtime/src/nvn/nvn_sets.cpp
    runtime/src/nvn/nvn_clears.cpp
    runtime/src/nvn/nvn_mask_clear.cpp
    runtime/src/nvn/nvn_draw_trace.cpp
    runtime/src/nvn/nvn_parallel.cpp
    runtime/src/vk_bridge.cpp
    runtime/src/vk_swapchain.cpp
    runtime/src/vk_gen.cpp
    runtime/src/vk_present.cpp
)
file(GLOB NX_GAME_SOURCES CONFIGURE_DEPENDS "${NX_GAME_DIR}/*.cpp")
list(APPEND NX_RUNTIME_SOURCES ${NX_GAME_SOURCES})

# Vulkan headers (the same registry version tools/gen_vk.py generated from). The loader comes with the GPU driver.
if(DEFINED ENV{VULKAN_SDK})
    set(NX_VULKAN_SDK "$ENV{VULKAN_SDK}" CACHE PATH "Vulkan SDK")
else()
    set(NX_VULKAN_SDK "C:/VulkanSDK/1.4.357.0" CACHE PATH "Vulkan SDK")
endif()

if(ANDROID)
    # NativeActivity app: lib<game>.so, entry android_main (android_native_app_glue).
    set(GLUE "${ANDROID_NDK}/sources/android/native_app_glue")
    add_library(${NX_GAME} SHARED ${NX_RUNTIME_SOURCES} runtime/src/platform_android_wrapper.cpp
        runtime/src/platform_android_input_wrapper.cpp runtime/src/platform_android_audio_wrapper.cpp
        runtime/src/hub_android.cpp runtime/src/relay_android.cpp third_party/save-relay/save_relay_jni.c
        runtime/src/amiibo_import.cpp runtime/src/platform_android_rumble.cpp
        "${GLUE}/android_native_app_glue.c")
    target_include_directories(${NX_GAME} PRIVATE runtime/include runtime/src "${NX_GAME_DIR}" "${NX_VULKAN_SDK}/include" "${GLUE}"
        third_party/save-relay)
    # Save sync (issue #81): the Rust runtime library (crates/runtime, with save-relay's C interface, feature ffi),
    # built for aarch64-linux-android by tools/build_android.sh; the generic block below links it. relay_android.cpp
    # and save-relay's JNI glue (third_party/save-relay) call into it.
    if(NOT NX_RUNTIME_ARCHIVE)
        message(FATAL_ERROR "NX_RUNTIME_ARCHIVE is not set: run tools/build_android.sh (it builds libacnh_runtime.a)")
    endif()
    # Our ANativeActivity_onCreate (platform_android_wrapper.cpp) runs first, on the UI thread, then calls the glue's.
    set_source_files_properties("${GLUE}/android_native_app_glue.c" PROPERTIES
        COMPILE_DEFINITIONS "ANativeActivity_onCreate=glue_ANativeActivity_onCreate")
    target_link_libraries(${NX_GAME} PRIVATE android log aaudio)
    # NX_ANDROID_GAME_IN_APP=ON: the game's code linked into lib<game>.so as before (comparisons; never published).
    option(NX_ANDROID_GAME_IN_APP "Link the game's code into the app's library" OFF)
    if(NX_ANDROID_GAME_IN_APP)
        target_link_libraries(${NX_GAME} PRIVATE ${NX_GAME_LIBS})
        target_compile_definitions(${NX_GAME} PRIVATE NX_GAME_ABI="${NX_GAME_ABI}")
    else()
        target_compile_definitions(${NX_GAME} PRIVATE NX_GAME_DYNAMIC NX_GAME_ABI="${NX_GAME_ABI}")
    endif()
    # libadrenotools (BSD-2-Clause): loads Turnip (tools/build_turnip.sh) instead of the phone's Adreno driver. Its
    # hook libraries (libhook_impl.so, libmain_hook.so, ...) go into the APK next to lib<game>.so.
    include(FetchContent)
    # Two open fixes of other people's, applied to that commit (third_party/patches/libadrenotools, issue #462): the
    # linker hack ran from a constructor at every launch, and died with SIGILL on Android 17 internal builds.
    FetchContent_Declare(adrenotools GIT_REPOSITORY https://github.com/bylaws/libadrenotools.git
                         GIT_TAG 8fae8ce254dfc1344527e05301e43f37dea2df80 GIT_SUBMODULES_RECURSE TRUE
                         PATCH_COMMAND ${CMAKE_COMMAND}
                             -DPATCH_DIR=${CMAKE_CURRENT_SOURCE_DIR}/third_party/patches/libadrenotools
                             -P ${CMAKE_CURRENT_SOURCE_DIR}/tools/apply_adrenotools_patches.cmake)
    FetchContent_MakeAvailable(adrenotools)
    target_link_libraries(${NX_GAME} PRIVATE adrenotools)
    add_dependencies(${NX_GAME} hook_impl main_hook file_redirect_hook gsl_alloc_hook)
    target_compile_options(${NX_GAME} PRIVATE -fvisibility=hidden -fno-semantic-interposition -march=armv8.2-a+crypto)
    # The runtime (not the game's code) with ThinLTO and, when a profile is given, profile-guided optimization: the
    # replay is spread over many functions and misses the instruction cache (~9 refills per 1000 instructions on the
    # S20 FE), what code layout by use helps with. NX_PGO=generate: an instrumented build that writes
    # <data folder>/acnh.profraw after NX_PGO_SECONDS of play (platform_android_wrapper.cpp);
    # NX_PGO=<file.profdata>: used.
    set(NX_PGO "" CACHE STRING "Android runtime PGO: generate, or a .profdata file")
    target_compile_options(${NX_GAME} PRIVATE -flto=thin)
    target_link_options(${NX_GAME} PRIVATE -flto=thin -Wl,--lto-O3)
    if(NX_PGO STREQUAL "generate")
        target_compile_options(${NX_GAME} PRIVATE -fprofile-instr-generate)
        target_link_options(${NX_GAME} PRIVATE -fprofile-instr-generate)
        target_compile_definitions(${NX_GAME} PRIVATE NX_PGO_GENERATE)
    elseif(NX_PGO)
        target_compile_options(${NX_GAME} PRIVATE "-fprofile-instr-use=${NX_PGO}" -Wno-profile-instr-out-of-date
                               -Wno-profile-instr-unprofiled -Wno-backend-plugin)
        target_link_options(${NX_GAME} PRIVATE "-fprofile-instr-use=${NX_PGO}")
    endif()
    # The glue's ANativeActivity_onCreate must be exported. 16 KB page alignment: Android 15+ devices with 16 KB pages.
    target_link_options(${NX_GAME} PRIVATE -u ANativeActivity_onCreate -Wl,-z,max-page-size=16384)
    # The game's code: lib<game>_game.so, linked against the app's library for the few functions it calls (nx::call,
    # svc, mrs, ...: NX_GAME_API). Never in the APK; tools/build_android.sh leaves it beside, for the game folder.
    if(NX_GAME_LIBS AND NOT NX_ANDROID_GAME_IN_APP)
        add_library(${NX_GAME}_game SHARED runtime/src/loader_wrapper.cpp)
        target_include_directories(${NX_GAME}_game PRIVATE runtime/include)
        target_compile_options(${NX_GAME}_game PRIVATE -fvisibility=hidden -march=armv8.2-a+crypto)
        target_compile_definitions(${NX_GAME}_game PRIVATE NX_GAME_ABI="${NX_GAME_ABI}" NX_GAME_ABI_ONLY)
        target_link_libraries(${NX_GAME}_game PRIVATE "$<LINK_LIBRARY:WHOLE_ARCHIVE,${NX_GAME_LIBS}>" ${NX_GAME})
        target_link_options(${NX_GAME}_game PRIVATE -Wl,-z,max-page-size=16384)
    endif()
elseif(IOS)
    # iOS (CMAKE_SYSTEM_NAME=iOS): the macOS player sources, built as ACNH.app. SDL3 and MoltenVK are static,
    # built into private/third_party/ios/<sdk>/ by tools/build_ios.sh (never committed) and found through
    # CMAKE_PREFIX_PATH and SDL3_DIR. There is no Vulkan loader: MoltenVK is linked into the app. No entitlements
    # file: a free Apple ID gets neither increased-memory-limit nor extended-virtual-addressing
    # (docs/apple-ios.md, 8.01).
    if(CMAKE_OSX_SYSROOT MATCHES "[Ss]imulator")
        set(_nx_ios_sdk iphonesimulator)
    else()
        set(_nx_ios_sdk iphoneos)
    endif()
    # CMAKE_FIND_ROOT_PATH_MODE_PACKAGE is ONLY for iOS, so CMAKE_PREFIX_PATH alone cannot reach an install
    # outside the SDK: point SDL3_DIR at the prefix tools/build_ios.sh installed.
    if(NOT SDL3_DIR)
        set(_nx_ios_sdl3 "${CMAKE_SOURCE_DIR}/private/third_party/ios/${_nx_ios_sdk}/sdl3/lib/cmake/SDL3")
        if(EXISTS "${_nx_ios_sdl3}/SDL3Config.cmake")
            set(SDL3_DIR "${_nx_ios_sdl3}" CACHE PATH "SDL3 built for iOS (tools/build_ios.sh)")
        endif()
    endif()
    find_package(SDL3 REQUIRED CONFIG)
    find_path(NX_VULKAN_INCLUDE vulkan/vulkan.h HINTS "${NX_VULKAN_SDK}/include" /opt/homebrew/include
              /opt/homebrew/opt/vulkan-headers/include /usr/local/include NO_CMAKE_FIND_ROOT_PATH)
    if(NOT NX_VULKAN_INCLUDE)
        message(FATAL_ERROR "Vulkan headers not found: set NX_VULKAN_INCLUDE (see tools/build_ios.sh)")
    endif()
    set(NX_IOS_MOLTENVK "${CMAKE_SOURCE_DIR}/private/third_party/ios/${_nx_ios_sdk}/moltenvk/lib/libMoltenVK.a"
        CACHE FILEPATH "Static MoltenVK built for iOS (tools/build_ios.sh)")
    if(NOT EXISTS "${NX_IOS_MOLTENVK}")
        message(FATAL_ERROR "MoltenVK not found at ${NX_IOS_MOLTENVK}: run tools/build_ios.sh <sdk>")
    endif()
    # save-relay in the player (issue #172): the Rust runtime library, built by tools/build_ios.sh
    # (RUSTFLAGS="--cfg acnh_sdl_host" cargo build -p acnh-runtime --release --target aarch64-apple-ios[-sim]), exports
    # acnh_relay_before_game and acnh_relay_after_game (crates/runtime/src/platform/unix_main.rs and the shared C++ host
    # call them); the generic block below links it.
    if(NOT NX_RUNTIME_ARCHIVE)
        message(FATAL_ERROR "NX_RUNTIME_ARCHIVE is not set: run tools/build_ios.sh <sdk> (it builds libacnh_runtime.a)")
    endif()
    # The small .ipa's first-start download (issue #231): Objective-C++ beside the player, a background URLSession and
    # its screens; its plan, checks and Dropbox sign-in are in the Rust runtime library above (appgame_ios.rs).
    enable_language(OBJCXX)
    add_executable(${NX_GAME} MACOSX_BUNDLE ${NX_RUNTIME_SOURCES} runtime/src/platform_unix_host.cpp
                   runtime/src/cpu_profile.cpp runtime/src/app_icon.cpp runtime/src/appgame_ios.mm)
    set_source_files_properties(runtime/src/appgame_ios.mm PROPERTIES COMPILE_OPTIONS "-fobjc-arc;-std=c++20")
    target_compile_definitions(${NX_GAME} PRIVATE NX_APPGAME_ABI="${NX_GAME_ABI}")
    # The game build(s) the linked code was recompiled from (tools/build_ios.sh reads them from game.ini): the small .ipa
    # refuses a downloaded game of another build. Empty accepts any.
    set(NX_APPGAME_BUILDS "" CACHE STRING "Game build id(s) the small .ipa accepts, comma separated")
    target_compile_definitions(${NX_GAME} PRIVATE NX_APPGAME_BUILDS="${NX_APPGAME_BUILDS}")
    if(NOT NX_IOS_SHORT_VERSION)
        set(NX_IOS_SHORT_VERSION "0.0.0")
    endif()
    if(NOT NX_IOS_BUNDLE_VERSION)
        set(NX_IOS_BUNDLE_VERSION "1")
    endif()
    set_target_properties(${NX_GAME} PROPERTIES
        OUTPUT_NAME ACNH
        MACOSX_BUNDLE_INFO_PLIST "${CMAKE_SOURCE_DIR}/ios/Info.plist.in"
        MACOSX_BUNDLE_SHORT_VERSION_STRING "${NX_IOS_SHORT_VERSION}"
        MACOSX_BUNDLE_BUNDLE_VERSION "${NX_IOS_BUNDLE_VERSION}")
    target_include_directories(${NX_GAME} PRIVATE runtime/include runtime/src "${NX_GAME_DIR}" "${NX_VULKAN_INCLUDE}")
    # MoltenVK is whole-archived (SDL looks it up, so no symbol reference would pull it in) and needs Metal and its
    # surroundings; SDL3's static target names the rest (UIKit, GameController, AVFoundation, ...).
    target_link_libraries(${NX_GAME} PRIVATE SDL3::SDL3
        "$<LINK_LIBRARY:WHOLE_ARCHIVE,${NX_IOS_MOLTENVK}>"
        "-framework Metal" "-framework MetalKit" "-framework QuartzCore" "-framework CoreGraphics"
        "-framework CoreFoundation" "-framework Foundation" "-framework UIKit" "-framework IOSurface"
        "-framework CoreVideo" "-framework GameController" "-framework AVFoundation"
        "-framework Security")  # Security: the Keychain holds the save sync app password (crates/runtime, relay_ios.rs)
    # iOS code signing refuses to load a library copied into Documents: the game's
    # code is linked in, as the macOS default.
    target_link_libraries(${NX_GAME} PRIVATE ${NX_GAME_LIBS})
    target_compile_options(${NX_GAME} PRIVATE -fvisibility=hidden)
elseif(APPLE)
    # macOS: SDL3 (window, input, audio) and the Vulkan loader + MoltenVK from Homebrew
    # (brew install sdl3 vulkan-headers vulkan-loader molten-vk).
    find_package(SDL3 REQUIRED CONFIG)
    find_path(NX_VULKAN_INCLUDE vulkan/vulkan.h HINTS /opt/homebrew/include /usr/local/include)
    add_executable(${NX_GAME} ${NX_RUNTIME_SOURCES} runtime/src/platform_unix_host.cpp
                   runtime/src/cpu_profile.cpp runtime/src/app_icon.cpp runtime/src/test_virtual_pad.cpp)
    target_include_directories(${NX_GAME} PRIVATE runtime/include runtime/src "${NX_GAME_DIR}" "${NX_VULKAN_INCLUDE}")
    target_link_libraries(${NX_GAME} PRIVATE SDL3::SDL3)
    if(NX_GAME_FROM_FOLDER)
        # The runtime's calls (NX_GAME_API) exported to game/macos-arm64/lib<game>_game.dylib, which resolves them at
        # load time (-undefined dynamic_lookup).
        target_compile_definitions(${NX_GAME} PRIVATE NX_GAME_DYNAMIC NX_GAME_ABI="${NX_GAME_ABI}")
        set_target_properties(${NX_GAME} PROPERTIES ENABLE_EXPORTS ON)
        if(NX_GAME_LIBS)
            add_library(${NX_GAME}_game SHARED runtime/src/loader_wrapper.cpp)
            target_include_directories(${NX_GAME}_game PRIVATE runtime/include)
            target_compile_options(${NX_GAME}_game PRIVATE -fvisibility=hidden)
            target_compile_definitions(${NX_GAME}_game PRIVATE NX_GAME_ABI="${NX_GAME_ABI}" NX_GAME_ABI_ONLY)
            target_link_libraries(${NX_GAME}_game PRIVATE "$<LINK_LIBRARY:WHOLE_ARCHIVE,${NX_GAME_LIBS}>")
            target_link_options(${NX_GAME}_game PRIVATE -undefined dynamic_lookup)
        endif()
    else()
        target_link_libraries(${NX_GAME} PRIVATE ${NX_GAME_LIBS})
    endif()
    target_compile_options(${NX_GAME} PRIVATE -fvisibility=hidden)
    # The executable loads near 0x1_0000_0000, below the guest ranges (0x40_0000_0000 and up). The game runs on its
    # own thread with a 64 MiB stack (crates/runtime/src/platform/unix_main.rs), so the main thread's stack size does
    # not matter.
elseif(UNIX)
    # Linux: SDL3 (window, input, audio) and the system Vulkan loader, as on macOS. SDL3 from the distribution or a
    # local build (-DCMAKE_PREFIX_PATH=<its install prefix>).
    find_package(SDL3 REQUIRED CONFIG)
    find_package(Threads REQUIRED)
    find_path(NX_VULKAN_INCLUDE vulkan/vulkan.h HINTS "${NX_VULKAN_SDK}/include" /usr/include /usr/local/include)
    add_executable(${NX_GAME} ${NX_RUNTIME_SOURCES} runtime/src/platform_unix_host.cpp runtime/src/cpu_profile.cpp
                   runtime/src/app_icon.cpp)
    target_include_directories(${NX_GAME} PRIVATE runtime/include runtime/src "${NX_GAME_DIR}" "${NX_VULKAN_INCLUDE}")
    target_link_libraries(${NX_GAME} PRIVATE SDL3::SDL3 Threads::Threads ${CMAKE_DL_LIBS})
    target_compile_options(${NX_GAME} PRIVATE -fvisibility=hidden -march=${NX_X86_MARCH} -ffp-contract=off)
    nx_add_cpu_guard(${NX_GAME})
    if(NX_GAME_FROM_FOLDER)
        # The runtime's calls (NX_GAME_API) exported to the game's library, which the player loads from the folder.
        target_compile_definitions(${NX_GAME} PRIVATE NX_GAME_DYNAMIC NX_GAME_ABI="${NX_GAME_ABI}")
        set_target_properties(${NX_GAME} PROPERTIES ENABLE_EXPORTS ON)
        if(NX_GAME_LIBS)  # with generated code at hand: the game folder's library too (lib<game>_game.so)
            foreach(lib ${NX_GAME_LIBS})
                set_target_properties(${lib} PROPERTIES POSITION_INDEPENDENT_CODE ON)
            endforeach()
            add_library(${NX_GAME}_game SHARED runtime/src/loader_wrapper.cpp)
            target_include_directories(${NX_GAME}_game PRIVATE runtime/include)
            target_compile_options(${NX_GAME}_game PRIVATE -fvisibility=hidden)
            target_compile_definitions(${NX_GAME}_game PRIVATE NX_GAME_ABI="${NX_GAME_ABI}" NX_GAME_ABI_ONLY)
            target_link_libraries(${NX_GAME}_game PRIVATE "$<LINK_LIBRARY:WHOLE_ARCHIVE,${NX_GAME_LIBS}>")
            nx_add_soft_fma(${NX_GAME}_game)
        endif()
    else()
        target_link_libraries(${NX_GAME} PRIVATE ${NX_GAME_LIBS})
        nx_add_soft_fma(${NX_GAME})
    endif()
    # The executable (PIE) loads near 0x55_5555_0000_0000, far above the guest ranges (0x40_0000_0000 and up). The
    # game runs on its own thread with a 64 MiB stack (crates/runtime/src/platform/unix_main.rs).
else()
    # Windows: SDL3 (window, input, audio, pickers; the C++ host hooks in platform_win_host.cpp) from SDL's VC
    # development package (-DCMAKE_PREFIX_PATH=<SDL3-x.y.z>, Prepare fetches it), the rest in Rust (platform/windows.rs,
    # platform/windows_main.rs), and the Vulkan loader of the GPU driver. Vulkan headers: NX_VULKAN_INCLUDE (the setup's
    # Vulkan-Headers) or the LunarG SDK.
    find_package(SDL3 REQUIRED CONFIG)
    find_path(NX_VULKAN_INCLUDE vulkan/vulkan.h HINTS "${NX_VULKAN_SDK}/Include")
    add_executable(${NX_GAME} ${NX_RUNTIME_SOURCES} runtime/src/platform_win_host.cpp
                   runtime/src/app_icon.cpp assets/acnhrecomp.manifest)
    nx_add_windows_rc(${NX_GAME} assets/acnhrecomp.rc)
    # Parsing these again took most of the runtime's compile time. Each file still includes what it uses: the other
    # platforms build without this.
    target_precompile_headers(${NX_GAME} PRIVATE
        <algorithm> <array> <atomic> <bit> <chrono> <cmath> <condition_variable> <cstdint> <cstdio> <cstdlib> <cstring>
        <deque> <filesystem> <fstream> <functional> <map> <memory> <mutex> <optional> <set> <sstream> <string>
        <string_view> <thread> <unordered_map> <unordered_set> <utility> <vector> <nx/runtime.h>)
    target_include_directories(${NX_GAME} PRIVATE runtime/include runtime/src "${NX_GAME_DIR}" "${NX_VULKAN_INCLUDE}")
    target_link_libraries(${NX_GAME} PRIVATE SDL3::SDL3 ole32 psapi winmm dxgi ws2_32 bcrypt synchronization)  # synchronization: WaitOnAddress, WakeByAddress*
    if(NX_X86_LEVEL STREQUAL "v2" AND CMAKE_CXX_COMPILER_ID MATCHES "Clang")  # clang-cl; v3: /arch:AVX2 from above
        target_compile_options(${NX_GAME} PRIVATE /clang:-march=${NX_X86_MARCH})
    endif()
    nx_add_cpu_guard(${NX_GAME})
    if(NX_GAME_FROM_FOLDER)
        # The game's code from game/windows-x64/<game>_game.dll, which the player hands its runtime calls to
        # (loader/: nx_game_bind).
        target_compile_definitions(${NX_GAME} PRIVATE NX_GAME_DYNAMIC NX_GAME_ABI="${NX_GAME_ABI}")
    else()
        target_link_libraries(${NX_GAME} PRIVATE ${NX_GAME_LIBS})
        nx_add_soft_fma(${NX_GAME})
    endif()
    # SDL3.dll next to the game, so it starts from a double click.
    add_custom_command(TARGET ${NX_GAME} POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy_if_different
                       $<TARGET_FILE:SDL3::SDL3> $<TARGET_FILE_DIR:${NX_GAME}>)
    # Temporal AA (nvn_temporal.cpp): AMD's FidelityFX SDK 2.4 API headers and its signed Vulkan DLLs (loader,
    # upscaler: FSR 3.1 / 4; frame generation), which Prepare fetches into private/third_party/ffx. Loaded
    # at run time from beside the exe; without them the setting does nothing.
    set(NX_FFX_DIR "${CMAKE_SOURCE_DIR}/private/third_party/ffx")
    if(EXISTS "${NX_FFX_DIR}/api/include/ffx_api.h")  # the SDK's own layout (its headers include ../../api/include)
        target_include_directories(${NX_GAME} PRIVATE "${NX_FFX_DIR}/api/include" "${NX_FFX_DIR}/upscalers/include"
                                   "${NX_FFX_DIR}/framegeneration/include")
        target_compile_definitions(${NX_GAME} PRIVATE NX_FFX)
        file(GLOB NX_FFX_DLLS "${NX_FFX_DIR}/bin/*.dll")
        foreach(dll ${NX_FFX_DLLS})
            add_custom_command(TARGET ${NX_GAME} POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy_if_different
                               "${dll}" $<TARGET_FILE_DIR:${NX_GAME}>)
        endforeach()
    endif()
    # Temporal AA's DLAA (nvn_temporal_dlss.cpp): NVIDIA's DLSS SDK (NGX headers, its static library for the /MD
    # runtime, nvngx_dlss.dll beside the exe), which Prepare fetches into private/third_party/dlss.
    set(NX_DLSS_DIR "${CMAKE_SOURCE_DIR}/private/third_party/dlss")
    if(EXISTS "${NX_DLSS_DIR}/include/nvsdk_ngx_vk.h" AND EXISTS "${NX_DLSS_DIR}/lib/nvsdk_ngx_d.lib")
        target_include_directories(${NX_GAME} PRIVATE "${NX_DLSS_DIR}/include")
        target_compile_definitions(${NX_GAME} PRIVATE NX_DLSS)
        target_link_libraries(${NX_GAME} PRIVATE "${NX_DLSS_DIR}/lib/nvsdk_ngx_d.lib")
        add_custom_command(TARGET ${NX_GAME} POST_BUILD COMMAND ${CMAKE_COMMAND} -E copy_if_different
                           "${NX_DLSS_DIR}/bin/nvngx_dlss.dll" $<TARGET_FILE_DIR:${NX_GAME}>)
    endif()
    if(CMAKE_CXX_COMPILER_ID MATCHES "Clang")
        # No fused multiply-add the guest code did not ask for (its float results must match).
        target_compile_options(${NX_GAME} PRIVATE /clang:-ffp-contract=off)
        # __builtin_cpu_supports (nx/cpu.h, the AES-NI path) needs compiler-rt's builtins, which clang-cl does not
        # link by itself: lib/clang/<version>/lib/windows next to the compiler.
        get_filename_component(NX_LLVM_DIR "${CMAKE_CXX_COMPILER}" DIRECTORY)
        file(GLOB NX_CLANG_RT "${NX_LLVM_DIR}/../lib/clang/*/lib/windows/clang_rt.builtins-x86_64.lib")
        if(NX_CLANG_RT)
            list(GET NX_CLANG_RT 0 NX_CLANG_RT)
            target_link_libraries(${NX_GAME} PRIVATE "${NX_CLANG_RT}")
        else()
            message(WARNING "clang_rt.builtins-x86_64.lib not found next to ${CMAKE_CXX_COMPILER}: the link will miss __cpu_model")
        endif()
    endif()
    # The runtime uses the portable C library (getenv, fopen, ...) on every host: no "_s" variants.
    target_compile_definitions(${NX_GAME} PRIVATE _CRT_SECURE_NO_WARNINGS _SILENCE_CXX20_U8PATH_DEPRECATION_WARNING)
    if(MSVC)
        # Keep host allocations low so the guest ranges (0x40_0000_0000..0x70_0000_0000) are always free; a big
        # main-thread stack (recompiled calls nest deeply); a link map for tools/symbolize.py.
        target_link_options(${NX_GAME} PRIVATE /STACK:67108864 /HIGHENTROPYVA:NO /MAP)
    endif()
endif()

# The Cargo-built runtime: the wrappers in runtime/src call it through cbindgen's acnh_runtime.h, so every player
# build passes both artifacts (a configure for the unit tests alone does not need them).
set(NX_RUNTIME_ARCHIVE "" CACHE FILEPATH "Rust runtime static library")
set(NX_RUNTIME_INCLUDE "" CACHE PATH "Directory containing cbindgen's acnh_runtime.h")
if(NX_RUNTIME_ARCHIVE OR NX_RUNTIME_INCLUDE)
    # The header is optional on iOS, whose player declares the relay functions it calls itself
    # (crates/runtime/src/platform/unix_main.rs and platform_wrapper.cpp).
    if(NOT EXISTS "${NX_RUNTIME_ARCHIVE}" OR (NOT IOS AND NOT EXISTS "${NX_RUNTIME_INCLUDE}/acnh_runtime.h"))
        message(FATAL_ERROR "NX_RUNTIME_ARCHIVE and NX_RUNTIME_INCLUDE must name built runtime artifacts")
    endif()
    add_library(acnh_runtime STATIC IMPORTED)
    set_target_properties(acnh_runtime PROPERTIES IMPORTED_LOCATION "${NX_RUNTIME_ARCHIVE}")
    if(NX_RUNTIME_INCLUDE)
        set_target_properties(acnh_runtime PROPERTIES INTERFACE_INCLUDE_DIRECTORIES "${NX_RUNTIME_INCLUDE}")
    endif()
    target_link_libraries(${NX_GAME} PRIVATE acnh_runtime)
    if(UNIX)
        find_package(Threads REQUIRED)
        target_link_libraries(${NX_GAME} PRIVATE Threads::Threads ${CMAKE_DL_LIBS} m)
        if(NOT APPLE AND NOT ANDROID)
            target_link_libraries(${NX_GAME} PRIVATE rt util)
        endif()
        if(APPLE AND NOT IOS)
            # The Mac's sleep and wake observer (crates/runtime/src/platform/sdl/sleep.rs, #477) uses objc2 and
            # NSNotificationCenter: the Objective-C runtime and Foundation.
            target_link_libraries(${NX_GAME} PRIVATE objc "-framework Foundation")
        endif()
    elseif(WIN32)
        target_link_libraries(${NX_GAME} PRIVATE userenv ntdll)
    endif()
endif()

# Compile the synthetic library with precisely the same ABI definition as this player.
option(NX_BOOT_SMOKE "Build the synthetic boot/frame fixture" OFF)
if(NX_BOOT_SMOKE)
    if(NOT UNIX OR APPLE OR ANDROID OR NOT NX_GAME_FROM_FOLDER OR NOT NX_GAME STREQUAL "acnh")
        message(FATAL_ERROR "NX_BOOT_SMOKE requires the Linux folder-loaded ACNH player")
    endif()
    add_library(boot_smoke_game SHARED crates/runtime/tests/fake_game/fake_game.cpp)
    target_include_directories(boot_smoke_game PRIVATE runtime/include)
    target_compile_definitions(boot_smoke_game PRIVATE NX_GAME_ABI="${NX_GAME_ABI}")
    set_target_properties(boot_smoke_game PROPERTIES OUTPUT_NAME acnh_game
                          LIBRARY_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/boot-smoke/game/linux-x64")
    add_dependencies(${NX_GAME} boot_smoke_game)
endif()

# The settings screen (runtime/src/ui): Dear ImGui (NX_IMGUI_DIR, above). Without it the screen is a stub;
# config.ini still works.
if(EXISTS "${NX_IMGUI_DIR}/imgui.cpp")
    target_sources(${NX_GAME} PRIVATE runtime/src/ui/ui.cpp runtime/src/ui/settings.cpp runtime/src/ui/amiibo_importer.cpp
        runtime/src/ui/i18n.cpp runtime/src/ui/theme.cpp runtime/src/ui/ui_cjk_font.cpp ${NX_IMGUI_DIR}/imgui.cpp ${NX_IMGUI_DIR}/imgui_draw.cpp ${NX_IMGUI_DIR}/imgui_tables.cpp
        ${NX_IMGUI_DIR}/imgui_widgets.cpp ${NX_IMGUI_DIR}/backends/imgui_impl_vulkan.cpp)
    target_include_directories(${NX_GAME} PRIVATE ${NX_IMGUI_DIR})
    target_compile_definitions(${NX_GAME} PRIVATE IMGUI_IMPL_VULKAN_NO_PROTOTYPES $<$<NOT:$<BOOL:${ANDROID}>>:NX_HAVE_SDL3>)
    # The screen's fonts (assets/fonts), compiled in as byte arrays, as the launcher's: Fredoka
    # for titles, Nunito for text (SIL OFL), Lucide's icons (ISC; the subset IconsLucide.h names).
    set(NX_UI_FONTS_GEN "${CMAKE_BINARY_DIR}/ui_fonts_gen")
    foreach(font Fredoka-600 Nunito-700 Lucide-launcher)
        set(ttf "${CMAKE_SOURCE_DIR}/assets/fonts/${font}.ttf")
        set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${ttf}")
        string(REPLACE "-" "_" var "k${font}")
        file(READ "${ttf}" hex HEX)
        string(REGEX REPLACE "([0-9a-f][0-9a-f])" "0x\\1," hex "${hex}")
        file(WRITE "${NX_UI_FONTS_GEN}/${font}.tmp" "static const unsigned char ${var}[] = {${hex}};\n")
        configure_file("${NX_UI_FONTS_GEN}/${font}.tmp" "${NX_UI_FONTS_GEN}/${font}.inc" COPYONLY)
    endforeach()
    target_include_directories(${NX_GAME} PRIVATE ${NX_UI_FONTS_GEN})
    set_source_files_properties(runtime/src/ui/ui_cjk_font.cpp PROPERTIES
        COMPILE_DEFINITIONS "NX_CJK_SC_TTF_PATH=\"${CMAKE_SOURCE_DIR}/assets/fonts/NotoSansSC-ui.ttf\";NX_CJK_KR_TTF_PATH=\"${CMAKE_SOURCE_DIR}/assets/fonts/NotoSansKR-ui.ttf\""
        OBJECT_DEPENDS "${CMAKE_SOURCE_DIR}/assets/fonts/NotoSansSC-ui.ttf;${CMAKE_SOURCE_DIR}/assets/fonts/NotoSansKR-ui.ttf")
else()
    message(STATUS "Dear ImGui not found in ${NX_IMGUI_DIR}: no settings screen")
    target_sources(${NX_GAME} PRIVATE runtime/src/ui/ui_stub.cpp runtime/src/ui/i18n.cpp)
endif()
target_sources(${NX_GAME} PRIVATE runtime/src/saves_wrapper.cpp runtime/src/host/hle_account.cpp)
target_link_libraries(${NX_GAME} PRIVATE nx_save_storage)
target_sources(${NX_GAME} PRIVATE runtime/src/hle_olsc.cpp)  # the Island Backup, kept with the saves (saves/mod.rs)

target_sources(${NX_GAME} PRIVATE runtime/src/save_unlink.cpp)
# zstd: fetched above the unit tests (nookkit_synthetic_test links it too).
target_sources(${NX_GAME} PRIVATE runtime/src/nookkit.cpp)
target_link_libraries(${NX_GAME} PRIVATE libzstd_static)
if(WIN32)
    set(ZLIB_USE_STATIC_LIBS ON)  # vcpkg's static zlib (Prepare): zs.lib
endif()
find_package(ZLIB QUIET)
if(ZLIB_FOUND)
    target_link_libraries(${NX_GAME} PRIVATE ZLIB::ZLIB)
    target_compile_definitions(${NX_GAME} PRIVATE NX_HAVE_ZLIB)
endif()
# A release build (.github/workflows/release.yml) names its version: git describe would give the previous tag when the
# packages are built before the release's tag exists, and 0.8.0 then called itself 0.7.0 (issue #76).
if(NX_BUILD_VERSION)
    set(NX_GIT_DESCRIBE "${NX_BUILD_VERSION}")
elseif("$ENV{NX_RELEASE_VERSION}" MATCHES "^v?[0-9]+\\.[0-9]+")
    set(NX_GIT_DESCRIBE "$ENV{NX_RELEASE_VERSION}")
else()
    execute_process(COMMAND git describe --always --dirty WORKING_DIRECTORY ${CMAKE_SOURCE_DIR}
                    OUTPUT_VARIABLE NX_GIT_DESCRIBE OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
endif()
if(NOT NX_GIT_DESCRIBE)
    set(NX_GIT_DESCRIBE "dev")
endif()
target_compile_definitions(${NX_GAME} PRIVATE NX_VERSION_STRING="${NX_GIT_DESCRIBE}")

if("subsdk0" IN_LIST NX_MODULES AND NOT NX_GAME_FROM_FOLDER)
    target_compile_definitions(${NX_GAME} PRIVATE NX_HAS_SUBSDK0)
endif()

# libvpx and libvorbis decode VP8/VP9 + Vorbis movies (services_wrapper.cpp; ACNH's opening movie). From the
# system: apt install libvpx-dev libvorbis-dev, brew install libvpx libvorbis. Without libvpx the movies play with
# black frames; without libvorbis the SDK's own Vorbis decoder is used.
find_package(PkgConfig QUIET)
if(PKG_CONFIG_FOUND AND NOT ANDROID AND NOT IOS)
    pkg_check_modules(VPX QUIET IMPORTED_TARGET vpx)
    pkg_check_modules(VORBIS QUIET IMPORTED_TARGET vorbis)
endif()
set(NX_VPX_TARGET PkgConfig::VPX)
set(NX_VORBIS_TARGET PkgConfig::VORBIS)
# Linux, from Prepare when the system has none (tools/build_libvpx.sh linux and tools/build_libvorbis.sh linux,
# issue #532): static builds under the toolchain cache, passed as -DNX_VPX_LINUX/-DNX_VORBIS_LINUX.
set(NX_VPX_LINUX "" CACHE PATH "libvpx built for Linux (tools/build_libvpx.sh linux)")
set(NX_VORBIS_LINUX "" CACHE PATH "libvorbis and libogg built for Linux (tools/build_libvorbis.sh linux)")
if(NOT ANDROID AND NOT IOS AND NOT VPX_FOUND AND NX_VPX_LINUX AND EXISTS "${NX_VPX_LINUX}/lib/libvpx.a")
    if(NOT TARGET nx_vpx)
        add_library(nx_vpx STATIC IMPORTED)
        set_target_properties(nx_vpx PROPERTIES IMPORTED_LOCATION "${NX_VPX_LINUX}/lib/libvpx.a"
                              INTERFACE_INCLUDE_DIRECTORIES "${NX_VPX_LINUX}/include")
    endif()
    set(VPX_FOUND TRUE)
    set(NX_VPX_TARGET nx_vpx)
    message(STATUS "libvpx: ${NX_VPX_LINUX}/lib/libvpx.a (Linux)")
endif()
if(NOT ANDROID AND NOT IOS AND NOT VORBIS_FOUND AND NX_VORBIS_LINUX
   AND EXISTS "${NX_VORBIS_LINUX}/lib/libvorbis.a" AND EXISTS "${NX_VORBIS_LINUX}/lib/libogg.a")
    if(NOT TARGET nx_vorbis)
        add_library(nx_vorbis STATIC IMPORTED)
        set_target_properties(nx_vorbis PROPERTIES IMPORTED_LOCATION "${NX_VORBIS_LINUX}/lib/libvorbis.a"
                              INTERFACE_INCLUDE_DIRECTORIES "${NX_VORBIS_LINUX}/include"
                              INTERFACE_LINK_LIBRARIES "${NX_VORBIS_LINUX}/lib/libogg.a")
    endif()
    set(VORBIS_FOUND TRUE)
    set(NX_VORBIS_TARGET nx_vorbis)
    message(STATUS "libvorbis: ${NX_VORBIS_LINUX}/lib/libvorbis.a (Linux)")
endif()
# Without pkg-config (a Mac with Homebrew's libvpx and libvorbis but no pkgconf) the libraries are looked up
# directly; before, such a build quietly had black movies. iOS skips both: Homebrew's macOS binaries do not link
# for iOS, so it gets NX_NO_VPX and NX_NO_VORBIS below.
if(NOT ANDROID AND NOT IOS AND NOT VPX_FOUND)
    find_path(NX_VPX_INCLUDE vpx/vpx_decoder.h
              HINTS $ENV{HOMEBREW_PREFIX}/include /opt/homebrew/include /opt/homebrew/opt/libvpx/include
                    /usr/local/include /usr/local/opt/libvpx/include
              PATHS /opt/homebrew/include /usr/local/include)
    find_library(NX_VPX_LIBRARY vpx
                 HINTS $ENV{HOMEBREW_PREFIX}/lib /opt/homebrew/lib /opt/homebrew/opt/libvpx/lib
                       /usr/local/lib /usr/local/opt/libvpx/lib
                 PATHS /opt/homebrew/lib /usr/local/lib)
    if(NX_VPX_INCLUDE AND NX_VPX_LIBRARY)
        if(NOT TARGET nx_vpx)
            add_library(nx_vpx INTERFACE IMPORTED)
            set_target_properties(nx_vpx PROPERTIES INTERFACE_INCLUDE_DIRECTORIES "${NX_VPX_INCLUDE}"
                                  INTERFACE_LINK_LIBRARIES "${NX_VPX_LIBRARY}")
        endif()
        set(VPX_FOUND TRUE)
        set(NX_VPX_TARGET nx_vpx)
        message(STATUS "libvpx: ${NX_VPX_LIBRARY} (without pkg-config)")
    endif()
endif()
if(NOT ANDROID AND NOT IOS AND NOT VORBIS_FOUND)
    find_path(NX_VORBIS_INCLUDE vorbis/codec.h
              HINTS $ENV{HOMEBREW_PREFIX}/include /opt/homebrew/include /opt/homebrew/opt/libvorbis/include
                    /usr/local/include /usr/local/opt/libvorbis/include
              PATHS /opt/homebrew/include /usr/local/include)
    find_library(NX_VORBIS_LIBRARY vorbis
                 HINTS $ENV{HOMEBREW_PREFIX}/lib /opt/homebrew/lib /opt/homebrew/opt/libvorbis/lib
                       /usr/local/lib /usr/local/opt/libvorbis/lib
                 PATHS /opt/homebrew/lib /usr/local/lib)
    find_library(NX_OGG_LIBRARY ogg
                 HINTS $ENV{HOMEBREW_PREFIX}/lib /opt/homebrew/lib /opt/homebrew/opt/libogg/lib
                       /usr/local/lib /usr/local/opt/libogg/lib
                 PATHS /opt/homebrew/lib /usr/local/lib)
    if(NX_VORBIS_INCLUDE AND NX_VORBIS_LIBRARY AND NX_OGG_LIBRARY)
        if(NOT TARGET nx_vorbis)
            add_library(nx_vorbis INTERFACE IMPORTED)
            set_target_properties(nx_vorbis PROPERTIES INTERFACE_INCLUDE_DIRECTORIES "${NX_VORBIS_INCLUDE}"
                                  INTERFACE_LINK_LIBRARIES "${NX_VORBIS_LIBRARY};${NX_OGG_LIBRARY}")
        endif()
        set(VORBIS_FOUND TRUE)
        set(NX_VORBIS_TARGET nx_vorbis)
        message(STATUS "libvorbis: ${NX_VORBIS_LIBRARY} (without pkg-config)")
    endif()
endif()
if(VORBIS_FOUND)
    target_link_libraries(${NX_GAME} PRIVATE ${NX_VORBIS_TARGET})
else()
    message(STATUS "libvorbis not found: movies use the SDK's Vorbis decoder")
    target_compile_definitions(${NX_GAME} PRIVATE NX_NO_VORBIS)
endif()
# Android: a libvpx cross-built with the NDK (decoder only, tools/build_libvpx.sh android) in
# private/third_party/libvpx-android, when present.
set(NX_VPX_ANDROID "${CMAKE_SOURCE_DIR}/private/third_party/libvpx-android" CACHE PATH "libvpx built for Android")
if(ANDROID AND NOT VPX_FOUND AND EXISTS "${NX_VPX_ANDROID}/lib/libvpx.a")
    if(NOT TARGET nx_vpx)
        add_library(nx_vpx STATIC IMPORTED)
        set_target_properties(nx_vpx PROPERTIES IMPORTED_LOCATION "${NX_VPX_ANDROID}/lib/libvpx.a"
                              INTERFACE_INCLUDE_DIRECTORIES "${NX_VPX_ANDROID}/include")
    endif()
    set(VPX_FOUND TRUE)
    set(NX_VPX_TARGET nx_vpx)
    message(STATUS "libvpx: ${NX_VPX_ANDROID}/lib/libvpx.a (Android)")
endif()
# iOS: the same, per SDK (tools/build_libvpx.sh iphoneos | iphonesimulator) in private/third_party/libvpx-ios/<sdk>.
# Without it the iPhone/iPad movies were black too (issue #253).
set(NX_VPX_IOS "${CMAKE_SOURCE_DIR}/private/third_party/libvpx-ios" CACHE PATH "libvpx built for iOS (per SDK)")
if(IOS AND NOT VPX_FOUND)
    if(CMAKE_OSX_SYSROOT MATCHES "[Ss]imulator")
        set(NX_VPX_IOS_SDK "${NX_VPX_IOS}/iphonesimulator")
    else()
        set(NX_VPX_IOS_SDK "${NX_VPX_IOS}/iphoneos")
    endif()
    if(EXISTS "${NX_VPX_IOS_SDK}/lib/libvpx.a")
        if(NOT TARGET nx_vpx)
            add_library(nx_vpx STATIC IMPORTED)
            set_target_properties(nx_vpx PROPERTIES IMPORTED_LOCATION "${NX_VPX_IOS_SDK}/lib/libvpx.a"
                                  INTERFACE_INCLUDE_DIRECTORIES "${NX_VPX_IOS_SDK}/include")
        endif()
        set(VPX_FOUND TRUE)
        set(NX_VPX_TARGET nx_vpx)
        message(STATUS "libvpx: ${NX_VPX_IOS_SDK}/lib/libvpx.a (iOS)")
    endif()
endif()
if(VPX_FOUND)
    target_link_libraries(${NX_GAME} PRIVATE ${NX_VPX_TARGET})
else()
    message(STATUS "libvpx not found: movies will show black frames")
    target_compile_definitions(${NX_GAME} PRIVATE NX_NO_VPX)
endif()
