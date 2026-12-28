# The VST3 and AU license check (RFC 0048 step 10, #401): the SDKs a plugin is built against for those formats must be
# under licenses that put nothing on the plugin's own, so a closed-source plugin may export too. The VST 3 SDK is MIT
# from 3.8 on; before, it was GPLv3 or Steinberg's proprietary license, which this check refuses. clap-wrapper must be
# MIT and Apple's AudioUnitSDK Apache-2.0. Checks only the roots given; fails with every problem listed.
#
#   cmake -DVST3_SDK_ROOT=<dir> [-DCLAP_WRAPPER_ROOT=<dir>] [-DAUDIOUNIT_SDK_ROOT=<dir>] -P daw-format-licenses.cmake
#
# It does not check the trademarks' terms: a plugin that names "VST" shows Steinberg's logo by the VST3 SDK's
# VST3_Usage_Guidelines.pdf, which the developer reads (docs/plugin-porting.md).
set(problems)

function(expect name file must label)
    set(text "")
    if(EXISTS "${file}" AND NOT IS_DIRECTORY "${file}")
        file(READ "${file}" text LIMIT 65536) # no more than a license needs
    endif()
    if(text STREQUAL "")
        list(APPEND problems "${name}: no license in ${file}")
    elseif(text MATCHES "GNU (Affero |Lesser )?General Public License")
        list(APPEND problems "${name} (${file}) is under the GPL: a plugin built with it would be bound by it")
    elseif(NOT text MATCHES "${must}")
        list(APPEND problems "${name} (${file}) is not under the ${label}")
    else()
        message("ok: ${name} is under the ${label}")
    endif()
    set(problems ${problems} PARENT_SCOPE)
endfunction()

if(NOT VST3_SDK_ROOT)
    message(FATAL_ERROR "FAIL: no VST3_SDK_ROOT given")
endif()
set(types "${VST3_SDK_ROOT}/pluginterfaces/vst/vsttypes.h")
set(major "")
set(minor "")
if(EXISTS "${types}")
    file(STRINGS "${types}" versions REGEX "^#define[ \t]+kVstVersion(Major|Minor)[ \t]" LIMIT_COUNT 2 LIMIT_INPUT 65536)
    foreach(line ${versions})
        if(line MATCHES "kVstVersionMajor[ \t]+([0-9]+)")
            set(major ${CMAKE_MATCH_1})
        elseif(line MATCHES "kVstVersionMinor[ \t]+([0-9]+)")
            set(minor ${CMAKE_MATCH_1})
        endif()
    endforeach()
endif()
if(major STREQUAL "" OR minor STREQUAL "")
    list(APPEND problems "the VST 3 SDK's version is not in ${types}")
elseif("${major}.${minor}" VERSION_LESS 3.8)
    list(APPEND problems "the VST 3 SDK is ${major}.${minor}: before 3.8 it is GPLv3 or Steinberg's proprietary license, not MIT")
else()
    message("ok: the VST 3 SDK is ${major}.${minor}")
endif()
# The SDK and each of its parts the wrapper compiles; each part is a repository with a license of its own.
expect("the VST 3 SDK" "${VST3_SDK_ROOT}/LICENSE.txt" "MIT License" "MIT license")
foreach(part base cmake pluginterfaces public.sdk)
    expect("the VST 3 SDK's ${part}" "${VST3_SDK_ROOT}/${part}/LICENSE.txt" "MIT License" "MIT license")
endforeach()
if(CLAP_WRAPPER_ROOT)
    expect("clap-wrapper" "${CLAP_WRAPPER_ROOT}/LICENSE" "MIT License" "MIT license")
endif()
if(AUDIOUNIT_SDK_ROOT)
    expect("the AudioUnitSDK" "${AUDIOUNIT_SDK_ROOT}/LICENSE.txt" "Apache License[ \t\r\n]+Version 2.0" "Apache License 2.0")
endif()

if(problems)
    foreach(problem ${problems})
        message("FAIL: ${problem}") # one line each, as FATAL_ERROR would wrap them
    endforeach()
    message(FATAL_ERROR "the DAW formats' SDKs fail the license check")
endif()
message("ok: the DAW formats' SDKs leave the plugin's license as it is")
