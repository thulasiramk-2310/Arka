// Which of the four ArkaOS Peaks pictures fits the time, for the login screen.
// The desktop's wallpaper plugin blends between them by the sun's height
// (wallpapers/dynamic/manifest.json); here each change happens at the middle of that blend.
.pragma library

// The sun's height in degrees and whether it is before solar noon, to about a degree:
// enough to choose a picture. Plain arithmetic from the date and the place.
function position(date, lat, lon) {
    var rad = Math.PI / 180
    var d = date.getTime() / 86400000 - 10957.5                       // days since noon UTC, 1 January 2000
    var g = (357.529 + 0.98560028 * d) * rad                          // the Earth's place on its orbit
    var l = (280.459 + 0.98564736 * d + 1.915 * Math.sin(g) + 0.020 * Math.sin(2 * g)) * rad
    var tilt = (23.439 - 0.00000036 * d) * rad
    var dec = Math.asin(Math.sin(tilt) * Math.sin(l))
    var ra = Math.atan2(Math.cos(tilt) * Math.sin(l), Math.cos(l)) / rad
    var hour = (280.46062 + 360.98564737 * d + lon - ra) % 360        // 0 at solar noon
    if (hour > 180) hour -= 360
    if (hour < -180) hour += 360
    var h = Math.asin(Math.sin(lat * rad) * Math.sin(dec) + Math.cos(lat * rad) * Math.cos(dec) * Math.cos(hour * rad))
    return { height: h / rad, rising: hour < 0 }
}

// place: an object with lat and lon, or null when the place isn't known. Then the hours decide.
function mood(date, place) {
    if (!place) {
        var t = date.getHours() + date.getMinutes() / 60
        return t < 6 || t >= 19 ? "Night" : t < 9 ? "Morning" : t < 16.5 ? "Day" : "Evening"
    }
    var sun = position(date, place.lat, place.lon)
    if (sun.rising)
        return sun.height < -3 ? "Night" : sun.height < 36 ? "Morning" : "Day"
    return sun.height > 21 ? "Day" : sun.height > -12 ? "Evening" : "Night"
}
