# Applies third_party/patches/libadrenotools/*.patch to the FetchContent source of libadrenotools (issue #462).
# Run by FetchContent_Declare's PATCH_COMMAND with the source folder as the working directory:
#   cmake -DPATCH_DIR=<third_party/patches/libadrenotools> [-DSRC=<libadrenotools checkout>] -P this-file
# Idempotent: a patch that is already in is skipped (git apply --reverse --check), so a second configure is a no-op.
# A patch that neither applies nor is in stops the configure: the pin moved, or the folder is not libadrenotools.
if(NOT SRC)
    get_filename_component(SRC "." ABSOLUTE)
endif()
find_program(GIT_EXE git REQUIRED)
if(NOT EXISTS "${SRC}/src/hook/hook_impl.cpp" OR NOT EXISTS "${SRC}/lib/linkernsbypass/android_linker_ns.cpp")
    message(FATAL_ERROR "apply_adrenotools_patches: ${SRC} is not a libadrenotools checkout with lib/linkernsbypass")
endif()

# patch file, folder it applies in (relative to SRC)
set(PATCHES
    "0001-hook_impl-check-linkernsbypass_load_status.patch|."
    "0002-linkernsbypass-resolve-on-first-use.patch|lib/linkernsbypass")
foreach(entry IN LISTS PATCHES)
    string(REPLACE "|" ";" parts "${entry}")
    list(GET parts 0 name)
    list(GET parts 1 where)
    set(patch "${PATCH_DIR}/${name}")
    if(NOT EXISTS "${patch}")
        message(FATAL_ERROR "apply_adrenotools_patches: ${patch} is missing (pass -DPATCH_DIR)")
    endif()
    set(dir "${SRC}/${where}")
    execute_process(COMMAND "${GIT_EXE}" apply --reverse --check "${patch}" WORKING_DIRECTORY "${dir}"
                    RESULT_VARIABLE already OUTPUT_QUIET ERROR_QUIET)
    if(already EQUAL 0)
        message(STATUS "libadrenotools: ${name} is already applied")
        continue()
    endif()
    execute_process(COMMAND "${GIT_EXE}" apply "${patch}" WORKING_DIRECTORY "${dir}"
                    RESULT_VARIABLE rc ERROR_VARIABLE err)
    if(NOT rc EQUAL 0)
        message(FATAL_ERROR "apply_adrenotools_patches: ${name} does not apply to the pinned libadrenotools: ${err}")
    endif()
    message(STATUS "libadrenotools: applied ${name}")
endforeach()
