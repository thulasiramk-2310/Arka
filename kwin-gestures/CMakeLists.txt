cmake_minimum_required(VERSION 3.16)
project(arka-gestures LANGUAGES CXX)

option(ARKA_GESTURES_PLUGIN "Build the KWin plugin (needs kwin-devel)" ON)

include(CTest)

# The decision logic has no KWin dependency, so its test builds anywhere.
add_executable(test_decision test_decision.cpp)
target_compile_features(test_decision PRIVATE cxx_std_17)
if(BUILD_TESTING)
    add_test(NAME decision COMMAND test_decision)
endif()

if(ARKA_GESTURES_PLUGIN)
    find_package(ECM REQUIRED NO_MODULE)
    set(CMAKE_MODULE_PATH ${ECM_MODULE_PATH})
    set(CMAKE_CXX_STANDARD 20)
    set(CMAKE_AUTOMOC ON)

    find_package(Qt6 REQUIRED COMPONENTS Core Gui Widgets DBus)
    find_package(KF6Config REQUIRED)
    find_package(KWin REQUIRED)

    # The IID is "org.kde.kwin.PluginFactoryInterface" + KWin's plugin version string.
    find_file(ARKA_KWIN_CONFIG_H config-kwin.h PATHS ${KWin_INCLUDE_DIRS} /usr/include/kwin REQUIRED)
    file(STRINGS ${ARKA_KWIN_CONFIG_H} _kwin_ver REGEX "define KWIN_PLUGIN_VERSION_STRING")
    string(REGEX REPLACE ".*\"([^\"]+)\".*" "\\1" _kwin_ver "${_kwin_ver}")
    message(STATUS "KWin plugin version string: ${_kwin_ver}")

    add_library(arka-gestures MODULE plugin.cpp)
    target_compile_definitions(arka-gestures PRIVATE ARKA_PLUGIN_IID="org.kde.kwin.PluginFactoryInterface${_kwin_ver}")
    set_target_properties(arka-gestures PROPERTIES PREFIX "")
    target_link_libraries(arka-gestures PRIVATE KWin::kwin Qt6::Core Qt6::Gui Qt6::DBus KF6::ConfigCore)

    # Loads the built plugin the way KWin does (QPluginLoader, then a cast to PluginFactory),
    # so a plugin KWin would refuse fails the build instead of shipping.
    add_executable(check_load check_load.cpp)
    target_link_libraries(check_load PRIVATE KWin::kwin Qt6::Core)
    add_dependencies(check_load arka-gestures)

    # KWin loads binary plugins from <qt plugin dir>/kwin/plugins.
    install(TARGETS arka-gestures DESTINATION ${KDE_INSTALL_QTPLUGINDIR}/kwin/plugins)
endif()
