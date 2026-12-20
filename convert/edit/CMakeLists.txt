cmake_minimum_required(VERSION 3.20)
project(arka-edit LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_AUTOMOC ON)

find_package(Qt6 6.6 REQUIRED COMPONENTS Gui Quick QuickControls2)

qt_add_executable(arka-edit main.cpp)
qt_add_resources(arka-edit "qml" PREFIX "/" FILES Edit.qml Player.qml)
# The shared spring (arka-motion), compiled in as the QML module org.arka.motion. The image build copies that
# folder next to this one and passes its place in ARKA_MOTION_DIR.
set(ARKA_MOTION_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../arka-motion" CACHE PATH "arka-motion")
set(ARKA_MOTION_FILES qmldir Spring.qml Motion.js)
list(TRANSFORM ARKA_MOTION_FILES PREPEND "${ARKA_MOTION_DIR}/")
foreach(f ${ARKA_MOTION_FILES})
    get_filename_component(n "${f}" NAME)
    set_source_files_properties("${f}" PROPERTIES QT_RESOURCE_ALIAS "${n}")
endforeach()
qt_add_resources(arka-edit "motion" PREFIX "/org/arka/motion" FILES ${ARKA_MOTION_FILES})
target_link_libraries(arka-edit PRIVATE Qt6::Gui Qt6::Quick Qt6::QuickControls2)
install(TARGETS arka-edit DESTINATION bin)
