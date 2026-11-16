cmake_minimum_required(VERSION 3.16)
project(KunEdlNative LANGUAGES CXX)

add_library(KunEdlNative SHARED
    src/GptParser.cpp
    src/DeviceIdentity.cpp
    src/SerialTransport.cpp
    src/SaharaClient.cpp
    src/SparseImage.cpp
    src/PartitionProtection.cpp
    src/xmlreader.cpp
    src/jsonreader.cpp
    src/DynamicSuper.cpp
    src/RawProgramParser.cpp
    src/FirehoseClient.cpp
    src/RawProgramWriter.cpp
    src/OplusVipSession.cpp
    src/SystemVersionReader.cpp
    src/FlashXml.cpp
    src/qtcompat.cpp
    src/capi.cpp
)

target_include_directories(KunEdlNative PRIVATE include)
target_compile_features(KunEdlNative PRIVATE cxx_std_17)

set_target_properties(KunEdlNative PROPERTIES
    OUTPUT_NAME "KunEdlNative"
    PREFIX ""
)
if (WIN32)
    target_link_libraries(KunEdlNative PRIVATE bcrypt ws2_32)
endif()

# 静态链接 MinGW C++/pthread 运行时 → KunEdlNative.dll 零外部依赖，可直接随应用发布
if (MINGW)
    target_link_options(KunEdlNative PRIVATE -static)
endif()
