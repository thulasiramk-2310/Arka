cmake_minimum_required(VERSION 3.20)
project(arka-wheel LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_AUTOMOC ON)

find_package(Qt6 6.6 REQUIRED COMPONENTS Gui Quick DBus)
find_package(KF6GlobalAccel REQUIRED)
find_package(KF6WindowSystem REQUIRED)
find_package(LayerShellQt REQUIRED)

qt_add_executable(arka-wheel main.cpp)
qt_add_resources(arka-wheel "qml" PREFIX "/" FILES Wheel.qml)
# The shared spring (arka-motion), compiled in as the QML module org.arka.motion. The image build copies that
# folder next to this one and passes its place in ARKA_MOTION_DIR.
set(ARKA_MOTION_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../arka-motion" CACHE PATH "arka-motion")
set(ARKA_MOTION_FILES qmldir Spring.qml Motion.js)
list(TRANSFORM ARKA_MOTION_FILES PREPEND "${ARKA_MOTION_DIR}/")
foreach(f ${ARKA_MOTION_FILES})
    get_filename_component(n "${f}" NAME)
    set_source_files_properties("${f}" PROPERTIES QT_RESOURCE_ALIAS "${n}")
endforeach()
qt_add_resources(arka-wheel "motion" PREFIX "/org/arka/motion" FILES ${ARKA_MOTION_FILES})
target_link_libraries(arka-wheel PRIVATE Qt6::Gui Qt6::Quick Qt6::DBus
    KF6::GlobalAccel KF6::WindowSystem LayerShellQt::Interface)
install(TARGETS arka-wheel DESTINATION bin)
