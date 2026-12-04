include(FetchContent)

function(prepare_manager_mingw_httplib_header source_dir output_dir)
    set(upstream_header "${source_dir}/httplib.h")
    set(patch "${CMAKE_CURRENT_FUNCTION_LIST_DIR}/patches/cpp-httplib-0.58.0-mingw-thread-exit.patch")
    set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${upstream_header}" "${patch}")
    find_package(Git REQUIRED)
    # Keep FetchContent's verified input intact and preserve the output mtime if
    # configuration produces the same header.
    set(staging "${output_dir}/staging")
    file(MAKE_DIRECTORY "${staging}")
    file(COPY_FILE "${upstream_header}" "${staging}/httplib.h")
    execute_process(
        COMMAND "${CMAKE_COMMAND}" -E env "GIT_CEILING_DIRECTORIES=${output_dir}"
            "${GIT_EXECUTABLE}" -c core.autocrlf=false apply --no-index "${patch}"
        WORKING_DIRECTORY "${staging}"
        COMMAND_ERROR_IS_FATAL ANY)
    file(COPY_FILE "${staging}/httplib.h" "${output_dir}/httplib.h" ONLY_IF_DIFFERENT)
endfunction()

function(configure_manager_mcp_http_backend)
    # CMake < 3.13 subprojects otherwise ignore the scoped option values below.
    set(CMAKE_POLICY_DEFAULT_CMP0077 NEW)
    set(CMAKE_POLICY_DEFAULT_CMP0126 NEW)
    set(ENABLE_PROGRAMS OFF)
    set(ENABLE_TESTING OFF)
    set(DISABLE_PACKAGE_CONFIG_AND_INSTALL ON)
    set(USE_STATIC_MBEDTLS_LIBRARY ON)
    set(USE_SHARED_MBEDTLS_LIBRARY OFF)
    set(LINK_WITH_PTHREAD ON)

    # Server workers share the TLS context's random generator and PSA state.
    set(MBEDTLS_USER_CONFIG_FILE "${CMAKE_CURRENT_BINARY_DIR}/mcp-mbedtls-config.h")
    file(CONFIGURE OUTPUT "${MBEDTLS_USER_CONFIG_FILE}" CONTENT
        "#define MBEDTLS_THREADING_C\n#define MBEDTLS_THREADING_PTHREAD\n")

    FetchContent_Declare(mcp_mbedtls
        URL https://github.com/Mbed-TLS/mbedtls/releases/download/mbedtls-3.6.7/mbedtls-3.6.7.tar.bz2
        URL_HASH SHA256=a7e8bcbec0e6f761b4af24f25677626b35f762f68eef79c08677a363212d11f6
        TLS_VERIFY ON
        SYSTEM
        EXCLUDE_FROM_ALL)
    # cpp-httplib 0.58.0. Import the header without its optional codecs or TLS discovery.
    FetchContent_Declare(mcp_httplib
        URL https://codeload.github.com/yhirose/cpp-httplib/tar.gz/4f3f9ef19be83ae97a5d9a059432dc00e445b7ab
        URL_HASH SHA256=415e8d638f6e2390f51565d4fdc86577dc0ef09f56da7ea74d7731d9da8349a6
        TLS_VERIFY ON
        SOURCE_SUBDIR header-only
        SYSTEM
        EXCLUDE_FROM_ALL)
    FetchContent_MakeAvailable(mcp_mbedtls mcp_httplib)
    find_package(Threads REQUIRED)

    add_library(manager_mcp_http_backend INTERFACE)
    set(httplib_include_dir "${mcp_httplib_SOURCE_DIR}")
    if(MINGW)
        # MinGW's worker shutdown can release emulated thread storage before C++
        # destructors run. Share immutable parser tables and keep SNI per session.
        set(httplib_include_dir "${CMAKE_CURRENT_BINARY_DIR}/mcp-httplib-mingw")
        prepare_manager_mingw_httplib_header("${mcp_httplib_SOURCE_DIR}" "${httplib_include_dir}")
    endif()
    target_include_directories(manager_mcp_http_backend SYSTEM INTERFACE "${httplib_include_dir}")
    target_compile_definitions(manager_mcp_http_backend INTERFACE
        CPPHTTPLIB_MBEDTLS_SUPPORT CPPHTTPLIB_REQUEST_URI_MAX_LENGTH=2048
        CPPHTTPLIB_HEADER_MAX_LENGTH=4096 CPPHTTPLIB_HEADER_MAX_COUNT=32)
    target_link_libraries(manager_mcp_http_backend INTERFACE MbedTLS::mbedtls Threads::Threads)
    if(WIN32)
        target_link_libraries(manager_mcp_http_backend INTERFACE ws2_32 crypt32)
    endif()

    install(FILES "${mcp_httplib_SOURCE_DIR}/LICENSE" DESTINATION licenses RENAME cpp-httplib-MIT.txt)
    install(FILES "${mcp_mbedtls_SOURCE_DIR}/LICENSE" DESTINATION licenses RENAME MbedTLS-LICENSE.txt)
    file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/MbedTLS-ATTRIBUTIONS.txt" [=[
Mbed TLS 3.6.7 and p256-m are used under Apache-2.0.
Copyright The Mbed TLS Contributors.

Project Everest and HACL* portions included with Mbed TLS are under Apache-2.0.
Copyright 2016-2018 INRIA and Microsoft Corporation.

The Apache-2.0 terms are in MbedTLS-LICENSE.txt.
Source: https://github.com/Mbed-TLS/mbedtls/releases/tag/mbedtls-3.6.7
]=])
    install(FILES "${CMAKE_CURRENT_BINARY_DIR}/MbedTLS-ATTRIBUTIONS.txt" DESTINATION licenses)
endfunction()

configure_manager_mcp_http_backend()
