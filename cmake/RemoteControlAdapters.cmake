qt_add_library(manager_remote_codec STATIC adapters/remote_control/json_codec.cpp)
target_link_libraries(manager_remote_codec PUBLIC manager_remote_application Qt6::Core PRIVATE project_options)
qt_add_library(manager_remote_gateway STATIC adapters/integration/remote_gateway.cpp adapters/integration/remote_gateway.hpp)
target_link_libraries(manager_remote_gateway PUBLIC manager_remote_application Qt6::Core Qt6::Concurrent PRIVATE project_options)
# Some Qt kit targets lose their imported-header classification when used through
# Qt's deferred target finalization. Keep SDK headers external to our warning gates.
target_include_directories(manager_remote_codec SYSTEM PUBLIC
    "$<TARGET_PROPERTY:Qt6::Core,INTERFACE_INCLUDE_DIRECTORIES>"
    "$<TARGET_PROPERTY:Qt6::Platform,INTERFACE_INCLUDE_DIRECTORIES>")
target_include_directories(manager_remote_gateway SYSTEM PUBLIC
    "$<TARGET_PROPERTY:Qt6::Core,INTERFACE_INCLUDE_DIRECTORIES>"
    "$<TARGET_PROPERTY:Qt6::Platform,INTERFACE_INCLUDE_DIRECTORIES>"
    "$<TARGET_PROPERTY:Qt6::Concurrent,INTERFACE_INCLUDE_DIRECTORIES>")
qt_add_library(manager_remote_websocket STATIC
    adapters/remote_control/websocket_server.cpp adapters/remote_control/websocket_server.hpp)
target_link_libraries(manager_remote_websocket PUBLIC manager_remote_codec Qt6::WebSockets PRIVATE project_options)
target_include_directories(manager_remote_websocket SYSTEM PUBLIC
    "$<TARGET_PROPERTY:Qt6::WebSockets,INTERFACE_INCLUDE_DIRECTORIES>"
    "$<TARGET_PROPERTY:Qt6::Network,INTERFACE_INCLUDE_DIRECTORIES>")
include("${CMAKE_CURRENT_LIST_DIR}/McpHttpDependency.cmake")
qt_add_library(manager_remote_identity STATIC adapters/remote_control/server_identity.cpp)
target_include_directories(manager_remote_identity PUBLIC "${PROJECT_SOURCE_DIR}")
target_link_libraries(manager_remote_identity PUBLIC Qt6::Network PRIVATE MbedTLS::mbedx509 project_options)
target_include_directories(manager_remote_identity SYSTEM PUBLIC
    "$<TARGET_PROPERTY:Qt6::Core,INTERFACE_INCLUDE_DIRECTORIES>"
    "$<TARGET_PROPERTY:Qt6::Platform,INTERFACE_INCLUDE_DIRECTORIES>"
    "$<TARGET_PROPERTY:Qt6::Network,INTERFACE_INCLUDE_DIRECTORIES>")
qt_add_library(manager_remote_mcp STATIC
    adapters/remote_control/mcp_dispatcher.cpp adapters/remote_control/mcp_dispatcher.hpp
    adapters/remote_control/mcp_http_server.cpp adapters/remote_control/mcp_http_server.hpp)
target_link_libraries(manager_remote_mcp PUBLIC manager_remote_codec Qt6::Network
    PRIVATE manager_mcp_http_backend project_options)
target_sources(redmibook-session PRIVATE apps/session/remote_runtime.cpp apps/session/remote_tls.cpp
    adapters/remote_control/interface_addresses.cpp)
if(WIN32)
    target_sources(redmibook-session PRIVATE adapters/windows/remote_control/home_assistant_discovery.cpp)
else()
    target_sources(redmibook-session PRIVATE adapters/linux/remote_control/home_assistant_discovery.cpp)
endif()
target_link_libraries(redmibook-session PRIVATE manager_remote_websocket manager_remote_mcp
    manager_remote_gateway manager_remote_native manager_remote_identity)
target_sources(manager_presentation PRIVATE presentation/home_assistant_settings.cpp)
if(BUILD_TESTING)
    qt_add_executable(remote-identity-tests tests/remote_identity_tests.cpp)
    target_link_libraries(remote-identity-tests PRIVATE manager_remote_identity project_options)
    add_test(NAME remote-identity-contract COMMAND remote-identity-tests)
    set_tests_properties(remote-identity-contract PROPERTIES TIMEOUT 10)
    qt_add_executable(remote-codec-tests tests/remote_codec_tests.cpp)
    target_link_libraries(remote-codec-tests PRIVATE manager_remote_codec project_options)
    add_test(NAME remote-codec-contract COMMAND remote-codec-tests)
    set_tests_properties(remote-codec-contract PROPERTIES TIMEOUT 10)
    qt_add_executable(remote-gateway-tests tests/remote_gateway_tests.cpp)
    target_link_libraries(remote-gateway-tests PRIVATE manager_remote_gateway project_options)
    add_test(NAME remote-gateway-contract COMMAND remote-gateway-tests)
    set_tests_properties(remote-gateway-contract PROPERTIES TIMEOUT 10)
    qt_add_executable(remote-websocket-tests tests/remote_websocket_tests.cpp)
    target_link_libraries(remote-websocket-tests PRIVATE manager_remote_websocket project_options)
    add_test(NAME remote-websocket-contract COMMAND remote-websocket-tests)
    set_tests_properties(remote-websocket-contract PROPERTIES TIMEOUT 15)
    qt_add_executable(remote-mcp-tests tests/remote_mcp_tests.cpp)
    target_link_libraries(remote-mcp-tests PRIVATE manager_remote_mcp project_options)
    add_test(NAME remote-mcp-contract COMMAND remote-mcp-tests)
    set_tests_properties(remote-mcp-contract PROPERTIES TIMEOUT 15)
    qt_add_executable(mcp-http-tests tests/mcp_http_tests.cpp)
    target_link_libraries(mcp-http-tests PRIVATE manager_remote_mcp manager_remote_identity project_options)
    add_test(NAME mcp-http-contract COMMAND mcp-http-tests)
    set_tests_properties(mcp-http-contract PROPERTIES TIMEOUT 20)
endif()
